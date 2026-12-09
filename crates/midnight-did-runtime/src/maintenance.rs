//! Ledger 9 contract-maintenance authority support for DID contracts.
//!
//! The types in this module expose only public authority metadata and a
//! callback-based signing boundary. Secret keys, user consent, transaction
//! funding, submission, and durable custody remain the caller's concern.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use async_trait::async_trait;
use midnight_coin_structure::contract::ContractAddress;
use midnight_compact_runtime::ledger::DefaultDB;
use midnight_ledger::structure::{
    ContractOperationVersion, ContractOperationVersionedVerifierKey, MaintenanceUpdate, Signature, SingleUpdate,
};
use midnight_onchain_runtime::state::{
    ContractMaintenanceAuthority, ContractMaintenanceVerifyingKey, ContractState, EntryPointBuf,
};

use crate::backend::BackendError;

/// Ledger 9 contract address used by the maintenance API.
pub type DidContractAddress = ContractAddress;
/// Compact circuit entry point used by the maintenance API.
pub type DidContractEntryPoint = EntryPointBuf;
/// Public Schnorr or ECDSA committee key.
pub type DidMaintenanceVerifyingKey = ContractMaintenanceVerifyingKey;
/// Signature returned by a protected maintenance signer.
pub type DidMaintenanceSignature = Signature;
/// Versioned verifier key installed for a Compact circuit.
pub type DidVersionedVerifierKey = ContractOperationVersionedVerifierKey;

/// Maximum number of Ledger operations in one DID maintenance update.
///
/// A verifier replacement consumes two operations: ordered remove then
/// insert. The cap bounds memory, signing-envelope size, and downstream proof
/// work before custody callbacks are invoked.
pub const MAX_DID_MAINTENANCE_OPERATIONS: usize = 64;

/// Errors raised while reading, composing, or authorizing maintenance.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DidMaintenanceError {
    /// A maintenance committee must contain at least one key.
    #[error("maintenance committee must not be empty")]
    EmptyCommittee,
    /// The threshold must be between one and the committee size.
    #[error("maintenance threshold {threshold} is invalid for a committee of {committee_len}")]
    InvalidThreshold {
        /// Requested threshold.
        threshold: u32,
        /// Number of committee keys.
        committee_len: usize,
    },
    /// Duplicate public keys make committee-index selection ambiguous.
    #[error("maintenance committee contains a duplicate public key")]
    DuplicateCommitteeKey,
    /// A deployment authority must start at counter zero.
    #[error("deployment maintenance authority must start at counter zero, got {0}")]
    DeploymentCounterNotZero(u32),
    /// The caller planned against stale indexer state.
    #[error("stale maintenance counter: expected {expected}, live state is {actual}")]
    StaleCounter {
        /// Counter supplied by the caller.
        expected: u32,
        /// Counter read from live state.
        actual: u32,
    },
    /// No more replay-safe maintenance updates can be composed.
    #[error("maintenance counter is exhausted")]
    CounterExhausted,
    /// At least one bounded maintenance operation is required.
    #[error("maintenance update must contain at least one operation")]
    EmptyUpdate,
    /// A decoded state belongs to a different contract than the one requested.
    #[error("DID state address mismatch: requested {requested:?}, decoded {actual:?}")]
    ContractAddressMismatch {
        /// Address requested from the indexer.
        requested: ContractAddress,
        /// Address embedded in the DID public state.
        actual: ContractAddress,
    },
    /// The DID identifier could not be decoded from public state.
    #[error("DID state identity could not be decoded: {0}")]
    StateIdentityDecode(String),
    /// The requested verifier key is not installed.
    #[error("verifier {entry_point:?} ({version:?}) is not installed")]
    VerifierMissing {
        /// Compact entry point.
        entry_point: EntryPointBuf,
        /// Ledger verifier version.
        version: DidVerifierVersion,
    },
    /// Insert never silently replaces an installed verifier key.
    #[error("verifier {entry_point:?} ({version:?}) is already installed")]
    VerifierAlreadyInstalled {
        /// Compact entry point.
        entry_point: EntryPointBuf,
        /// Ledger verifier version.
        version: DidVerifierVersion,
    },
    /// A verifier slot may be changed only once per plan.
    #[error("verifier {entry_point:?} ({version:?}) is already updated in this plan")]
    VerifierSlotAlreadyUpdated {
        /// Compact entry point.
        entry_point: EntryPointBuf,
        /// Ledger verifier version.
        version: DidVerifierVersion,
    },
    /// A plan exceeded its explicit resource bound.
    #[error("maintenance update exceeds the {limit}-operation limit")]
    TooManyOperations {
        /// Maximum operations accepted by the reusable planner.
        limit: usize,
    },
    /// One plan may replace the authority at most once.
    #[error("maintenance authority is already rotated in this update")]
    AuthorityAlreadyRotated,
    /// The signer is not a member of the live committee.
    #[error("maintenance signer is not in the live committee")]
    SignerNotInCommittee,
    /// A committee member may sign at most once.
    #[error("maintenance signer was supplied more than once")]
    DuplicateSigner,
    /// The callback returned a signature that does not match its public key.
    #[error("maintenance signer returned an invalid signature")]
    InvalidSignature,
    /// Not enough distinct committee members authorized the update.
    #[error("maintenance threshold not met: got {signatures}, need {threshold}")]
    InsufficientSignatures {
        /// Number of valid distinct signatures.
        signatures: usize,
        /// Required threshold.
        threshold: u32,
    },
    /// A protected signer callback failed.
    #[error("maintenance signer failed: {0}")]
    SignerFailure(String),
    /// The pinned wrapper does not understand a newer Ledger verifier variant.
    #[error("unsupported Ledger verifier-key version")]
    UnsupportedVerifierVersion,
}

/// Public Ledger 9 contract-maintenance authority metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DidMaintenanceAuthority {
    committee: Vec<ContractMaintenanceVerifyingKey>,
    threshold: u32,
    counter: u32,
}

impl DidMaintenanceAuthority {
    /// Create a deployment authority. Deployment always starts at counter zero.
    pub fn for_deployment(
        committee: Vec<ContractMaintenanceVerifyingKey>,
        threshold: u32,
    ) -> Result<Self, DidMaintenanceError> {
        Self::new(committee, threshold, 0)
    }

    /// Decode and validate public authority metadata read from Ledger 9 state.
    pub fn from_ledger(authority: ContractMaintenanceAuthority) -> Result<Self, DidMaintenanceError> {
        Self::new(authority.committee, authority.threshold, authority.counter)
    }

    fn new(
        committee: Vec<ContractMaintenanceVerifyingKey>,
        threshold: u32,
        counter: u32,
    ) -> Result<Self, DidMaintenanceError> {
        if committee.is_empty() {
            return Err(DidMaintenanceError::EmptyCommittee);
        }
        if threshold == 0 || threshold as usize > committee.len() {
            return Err(DidMaintenanceError::InvalidThreshold {
                threshold,
                committee_len: committee.len(),
            });
        }
        let unique: BTreeSet<_> = committee.iter().cloned().collect();
        if unique.len() != committee.len() {
            return Err(DidMaintenanceError::DuplicateCommitteeKey);
        }
        Ok(Self {
            committee,
            threshold,
            counter,
        })
    }

    /// Ordered public committee keys. Their indices are part of Ledger signatures.
    pub fn committee(&self) -> &[ContractMaintenanceVerifyingKey] {
        &self.committee
    }

    /// Number of distinct committee signatures required.
    pub fn threshold(&self) -> u32 {
        self.threshold
    }

    /// Live replay counter.
    pub fn counter(&self) -> u32 {
        self.counter
    }

    /// Convert to the pinned Ledger 9 authority type.
    pub fn to_ledger(&self) -> ContractMaintenanceAuthority {
        ContractMaintenanceAuthority {
            committee: self.committee.clone(),
            threshold: self.threshold,
            counter: self.counter,
        }
    }

    pub(crate) fn require_deployment_counter(&self) -> Result<(), DidMaintenanceError> {
        if self.counter == 0 {
            Ok(())
        } else {
            Err(DidMaintenanceError::DeploymentCounterNotZero(self.counter))
        }
    }
}

/// Ledger verifier-key generation stored for a Compact entry point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DidVerifierVersion {
    /// Legacy zk-stdlib v1 verifier stored in `ContractOperation.v2`.
    V3,
    /// Current zk-stdlib v2 verifier stored in `ContractOperation.v3`.
    V4,
}

impl DidVerifierVersion {
    fn to_ledger(self) -> ContractOperationVersion {
        match self {
            Self::V3 => ContractOperationVersion::V3,
            Self::V4 => ContractOperationVersion::V4,
        }
    }
}

fn verifier_version(key: &ContractOperationVersionedVerifierKey) -> Result<DidVerifierVersion, DidMaintenanceError> {
    match key {
        ContractOperationVersionedVerifierKey::V3(_) => Ok(DidVerifierVersion::V3),
        ContractOperationVersionedVerifierKey::V4(_) => Ok(DidVerifierVersion::V4),
        _ => Err(DidMaintenanceError::UnsupportedVerifierVersion),
    }
}

/// One installed verifier key in live Ledger 9 contract state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DidInstalledVerifier {
    /// Compact circuit entry point.
    pub entry_point: EntryPointBuf,
    /// Versioned proof verifier.
    pub verifier_key: ContractOperationVersionedVerifierKey,
}

impl DidInstalledVerifier {
    /// Ledger verifier generation.
    pub fn version(&self) -> Result<DidVerifierVersion, DidMaintenanceError> {
        verifier_version(&self.verifier_key)
    }
}

/// Public maintenance projection decoded from a full Ledger `ContractState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DidMaintenanceState {
    address: ContractAddress,
    authority: DidMaintenanceAuthority,
    verifiers: BTreeMap<(EntryPointBuf, DidVerifierVersion), ContractOperationVersionedVerifierKey>,
}

impl DidMaintenanceState {
    /// Decode live authority and verifier metadata from a full contract state.
    pub fn from_contract_state(
        address: ContractAddress,
        state: &ContractState<DefaultDB>,
    ) -> Result<Self, DidMaintenanceError> {
        let actual = crate::state_decode::did_contract_address(state)
            .map_err(|error| DidMaintenanceError::StateIdentityDecode(error.to_string()))?;
        if actual != address {
            return Err(DidMaintenanceError::ContractAddressMismatch {
                requested: address,
                actual,
            });
        }
        let authority = DidMaintenanceAuthority::from_ledger(state.maintenance_authority.clone())?;
        let mut verifiers = BTreeMap::new();
        for operation in state.operations.iter() {
            let entry_point = (*operation.0).clone();
            if let Some(key) = &operation.1.v2 {
                verifiers.insert(
                    (entry_point.clone(), DidVerifierVersion::V3),
                    ContractOperationVersionedVerifierKey::V3(key.clone()),
                );
            }
            if let Some(key) = &operation.1.v3 {
                verifiers.insert(
                    (entry_point, DidVerifierVersion::V4),
                    ContractOperationVersionedVerifierKey::V4(key.clone()),
                );
            }
        }
        Ok(Self {
            address,
            authority,
            verifiers,
        })
    }

    /// Decode tagged Ledger 9 `ContractState` bytes.
    pub fn from_bytes(address: ContractAddress, bytes: &[u8]) -> Result<Self, BackendError> {
        let state = crate::state_decode::contract_state_from_bytes(bytes)?;
        Self::from_contract_state(address, &state).map_err(|error| BackendError::Decode(error.to_string()))
    }

    /// Contract address bound into every maintenance signature.
    pub fn address(&self) -> ContractAddress {
        self.address
    }

    /// Live public authority metadata.
    pub fn authority(&self) -> &DidMaintenanceAuthority {
        &self.authority
    }

    /// Deterministically ordered installed verifier keys.
    pub fn installed_verifiers(&self) -> Vec<DidInstalledVerifier> {
        self.verifiers
            .iter()
            .map(|((entry_point, _), verifier_key)| DidInstalledVerifier {
                entry_point: entry_point.clone(),
                verifier_key: verifier_key.clone(),
            })
            .collect()
    }

    /// Look up an installed verifier key.
    pub fn verifier(
        &self,
        entry_point: &EntryPointBuf,
        version: DidVerifierVersion,
    ) -> Option<&ContractOperationVersionedVerifierKey> {
        self.verifiers.get(&(entry_point.clone(), version))
    }
}

/// Public signing payload passed to a custody-owned signer callback.
#[derive(Clone, PartialEq, Eq)]
pub struct DidMaintenanceSigningRequest {
    address: ContractAddress,
    counter: u32,
    envelope: Vec<u8>,
}

impl fmt::Debug for DidMaintenanceSigningRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DidMaintenanceSigningRequest")
            .field("address", &self.address)
            .field("counter", &self.counter)
            .field("envelope_len", &self.envelope.len())
            .finish()
    }
}

impl DidMaintenanceSigningRequest {
    /// Contract address covered by the Ledger signing envelope.
    pub fn address(&self) -> ContractAddress {
        self.address
    }

    /// Replay counter covered by the Ledger signing envelope.
    pub fn counter(&self) -> u32 {
        self.counter
    }

    /// Canonical Ledger 9 bytes to sign.
    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }
}

/// Protected maintenance signer boundary.
///
/// Implementations may delegate to a secure enclave, platform keystore, HSM,
/// or remote custody service. No method exports secret key material.
#[async_trait]
pub trait DidMaintenanceSigner: Send + Sync {
    /// Public committee key used to select the Ledger committee index.
    fn verifying_key(&self) -> ContractMaintenanceVerifyingKey;

    /// Authorize the exact canonical Ledger signing envelope.
    async fn sign(&self, request: &DidMaintenanceSigningRequest) -> Result<Signature, DidMaintenanceError>;
}

/// Bounded, locally validated maintenance-update composer.
#[derive(Debug, Clone)]
pub struct DidMaintenancePlan {
    before: DidMaintenanceState,
    projected_verifiers: BTreeMap<(EntryPointBuf, DidVerifierVersion), ContractOperationVersionedVerifierKey>,
    projected_authority: DidMaintenanceAuthority,
    updates: Vec<SingleUpdate>,
    touched_verifier_slots: BTreeSet<(EntryPointBuf, DidVerifierVersion)>,
    rotated: bool,
}

impl DidMaintenancePlan {
    /// Start a plan against an explicitly observed counter.
    pub fn new(state: DidMaintenanceState, expected_counter: u32) -> Result<Self, DidMaintenanceError> {
        let actual = state.authority.counter;
        if expected_counter != actual {
            return Err(DidMaintenanceError::StaleCounter {
                expected: expected_counter,
                actual,
            });
        }
        if actual == u32::MAX {
            return Err(DidMaintenanceError::CounterExhausted);
        }
        Ok(Self {
            projected_verifiers: state.verifiers.clone(),
            projected_authority: state.authority.clone(),
            before: state,
            updates: Vec::new(),
            touched_verifier_slots: BTreeSet::new(),
            rotated: false,
        })
    }

    fn ensure_capacity(&self, additional: usize) -> Result<(), DidMaintenanceError> {
        if self.updates.len().saturating_add(additional) > MAX_DID_MAINTENANCE_OPERATIONS {
            return Err(DidMaintenanceError::TooManyOperations {
                limit: MAX_DID_MAINTENANCE_OPERATIONS,
            });
        }
        Ok(())
    }

    fn ensure_untouched(
        &self,
        entry_point: &EntryPointBuf,
        version: DidVerifierVersion,
    ) -> Result<(), DidMaintenanceError> {
        if self.touched_verifier_slots.contains(&(entry_point.clone(), version)) {
            return Err(DidMaintenanceError::VerifierSlotAlreadyUpdated {
                entry_point: entry_point.clone(),
                version,
            });
        }
        Ok(())
    }

    /// Insert a verifier only when the entry-point/version slot is empty.
    pub fn insert_verifier(
        &mut self,
        entry_point: EntryPointBuf,
        verifier_key: ContractOperationVersionedVerifierKey,
    ) -> Result<&mut Self, DidMaintenanceError> {
        let version = verifier_version(&verifier_key)?;
        let slot = (entry_point.clone(), version);
        if self.projected_verifiers.contains_key(&slot) {
            return Err(DidMaintenanceError::VerifierAlreadyInstalled { entry_point, version });
        }
        self.ensure_untouched(&entry_point, version)?;
        self.ensure_capacity(1)?;
        self.updates
            .push(SingleUpdate::VerifierKeyInsert(entry_point, verifier_key.clone()));
        self.projected_verifiers.insert(slot.clone(), verifier_key);
        self.touched_verifier_slots.insert(slot);
        Ok(self)
    }

    /// Remove an installed verifier key.
    pub fn remove_verifier(
        &mut self,
        entry_point: EntryPointBuf,
        version: DidVerifierVersion,
    ) -> Result<&mut Self, DidMaintenanceError> {
        let slot = (entry_point.clone(), version);
        if !self.projected_verifiers.contains_key(&slot) {
            return Err(DidMaintenanceError::VerifierMissing { entry_point, version });
        }
        self.ensure_untouched(&entry_point, version)?;
        self.ensure_capacity(1)?;
        self.projected_verifiers.remove(&slot);
        self.updates
            .push(SingleUpdate::VerifierKeyRemove(entry_point, version.to_ledger()));
        self.touched_verifier_slots.insert(slot);
        Ok(self)
    }

    /// Replace a verifier as an ordered remove/insert pair in one update.
    pub fn replace_verifier(
        &mut self,
        entry_point: EntryPointBuf,
        verifier_key: ContractOperationVersionedVerifierKey,
    ) -> Result<&mut Self, DidMaintenanceError> {
        let version = verifier_version(&verifier_key)?;
        let slot = (entry_point.clone(), version);
        if !self.projected_verifiers.contains_key(&slot) {
            return Err(DidMaintenanceError::VerifierMissing { entry_point, version });
        }
        self.ensure_untouched(&entry_point, version)?;
        self.ensure_capacity(2)?;
        self.updates.push(SingleUpdate::VerifierKeyRemove(
            entry_point.clone(),
            version.to_ledger(),
        ));
        self.updates
            .push(SingleUpdate::VerifierKeyInsert(entry_point, verifier_key.clone()));
        self.projected_verifiers.insert(slot.clone(), verifier_key);
        self.touched_verifier_slots.insert(slot);
        Ok(self)
    }

    /// Rotate to a new public committee. The live committee authorizes this plan.
    pub fn rotate_authority(
        &mut self,
        committee: Vec<ContractMaintenanceVerifyingKey>,
        threshold: u32,
    ) -> Result<&mut Self, DidMaintenanceError> {
        if self.rotated {
            return Err(DidMaintenanceError::AuthorityAlreadyRotated);
        }
        self.ensure_capacity(1)?;
        let next_counter = self
            .before
            .authority
            .counter
            .checked_add(1)
            .ok_or(DidMaintenanceError::CounterExhausted)?;
        let authority = DidMaintenanceAuthority::new(committee, threshold, next_counter)?;
        self.updates.push(SingleUpdate::ReplaceAuthority(authority.to_ledger()));
        self.projected_authority = authority;
        self.rotated = true;
        Ok(self)
    }

    /// Canonical operations in their Ledger application order.
    pub fn updates(&self) -> &[SingleUpdate] {
        &self.updates
    }

    /// Ask protected signers to authorize and locally verify the plan.
    pub async fn authorize(
        self,
        signers: &[&dyn DidMaintenanceSigner],
    ) -> Result<SignedDidMaintenanceUpdate, DidMaintenanceError> {
        if self.updates.is_empty() {
            return Err(DidMaintenanceError::EmptyUpdate);
        }
        let mut update = MaintenanceUpdate::new(self.before.address, self.updates, self.before.authority.counter);
        let request = DidMaintenanceSigningRequest {
            address: self.before.address,
            counter: self.before.authority.counter,
            envelope: update.data_to_sign(),
        };
        let mut indices = BTreeSet::new();
        for signer in signers {
            let key = signer.verifying_key();
            let Some(index) = self
                .before
                .authority
                .committee
                .iter()
                .position(|candidate| candidate == &key)
            else {
                return Err(DidMaintenanceError::SignerNotInCommittee);
            };
            if !indices.insert(index) {
                return Err(DidMaintenanceError::DuplicateSigner);
            }
            let signature = signer.sign(&request).await?;
            if !verify_signature(&key, request.envelope(), &signature) {
                return Err(DidMaintenanceError::InvalidSignature);
            }
            update = update.add_signature(index as u32, signature);
        }
        if indices.len() < self.before.authority.threshold as usize {
            return Err(DidMaintenanceError::InsufficientSignatures {
                signatures: indices.len(),
                threshold: self.before.authority.threshold,
            });
        }

        let mut authority = self.projected_authority;
        if !self.rotated {
            authority.counter = authority
                .counter
                .checked_add(1)
                .ok_or(DidMaintenanceError::CounterExhausted)?;
        }
        let projected_state = DidMaintenanceState {
            address: self.before.address,
            authority,
            verifiers: self.projected_verifiers,
        };
        Ok(SignedDidMaintenanceUpdate {
            update,
            projected_state,
        })
    }
}

fn verify_signature(key: &ContractMaintenanceVerifyingKey, message: &[u8], signature: &Signature) -> bool {
    match (key, signature) {
        (ContractMaintenanceVerifyingKey::Schnorr(key), Signature::Schnorr(signature)) => {
            key.verify(message, signature)
        }
        (ContractMaintenanceVerifyingKey::ECDSA(key), Signature::ECDSA(signature)) => key.verify(message, signature),
        _ => false,
    }
}

/// Ledger-native authorized update and its non-final projected public state.
#[derive(Debug, Clone)]
pub struct SignedDidMaintenanceUpdate {
    update: MaintenanceUpdate<DefaultDB>,
    projected_state: DidMaintenanceState,
}

impl SignedDidMaintenanceUpdate {
    /// Authorized Ledger 9 update for a provider to fund and submit.
    pub fn ledger_update(&self) -> &MaintenanceUpdate<DefaultDB> {
        &self.update
    }

    /// Consume the wrapper and return the Ledger 9 update.
    pub fn into_ledger_update(self) -> MaintenanceUpdate<DefaultDB> {
        self.update
    }

    /// Expected state after successful application.
    ///
    /// This is not finality evidence; callers must reconcile it with the live
    /// indexer after the provider returns a durable receipt.
    pub fn projected_state(&self) -> &DidMaintenanceState {
        &self.projected_state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use midnight_base_crypto::schnorr::SigningKey;
    use midnight_compact_runtime::FixedBytes;
    use midnight_compact_runtime::ledger::constructor_cell;
    use midnight_onchain_runtime::state::{ContractOperation, StateValue};
    use midnight_storage::storage::HashMap;
    use midnight_transient_crypto::proofs::VerifierKey;
    use rand::rngs::StdRng;
    use rand::{Rng, SeedableRng};

    struct TestSigner {
        key: SigningKey,
        corrupt: bool,
    }

    impl TestSigner {
        fn new(seed: u64) -> Self {
            Self {
                key: SigningKey::sample(StdRng::seed_from_u64(seed)),
                corrupt: false,
            }
        }

        fn public_key(&self) -> ContractMaintenanceVerifyingKey {
            ContractMaintenanceVerifyingKey::Schnorr(self.key.verifying_key())
        }
    }

    #[async_trait]
    impl DidMaintenanceSigner for TestSigner {
        fn verifying_key(&self) -> ContractMaintenanceVerifyingKey {
            self.public_key()
        }

        async fn sign(&self, request: &DidMaintenanceSigningRequest) -> Result<Signature, DidMaintenanceError> {
            let message = if self.corrupt {
                b"not-the-maintenance-envelope".as_slice()
            } else {
                request.envelope()
            };
            let mut rng = StdRng::seed_from_u64(42);
            Ok(Signature::Schnorr(self.key.sign(&mut rng, message)))
        }
    }

    fn address(seed: u64) -> ContractAddress {
        StdRng::seed_from_u64(seed).r#gen()
    }

    fn verifier(seed: u64) -> ContractOperationVersionedVerifierKey {
        let key: VerifierKey = StdRng::seed_from_u64(seed).r#gen();
        ContractOperationVersionedVerifierKey::V4(key)
    }

    fn state(
        address: ContractAddress,
        authority: DidMaintenanceAuthority,
        entries: impl IntoIterator<Item = (EntryPointBuf, ContractOperationVersionedVerifierKey)>,
    ) -> DidMaintenanceState {
        let verifiers = entries
            .into_iter()
            .map(|(entry_point, key)| {
                let version = verifier_version(&key).unwrap();
                ((entry_point, version), key)
            })
            .collect();
        DidMaintenanceState {
            address,
            authority,
            verifiers,
        }
    }

    fn contract_data(address: ContractAddress) -> StateValue<DefaultDB> {
        let chunk0 = StateValue::Array(
            vec![
                StateValue::Null,
                StateValue::Null,
                StateValue::Null,
                constructor_cell(crate::types::ContractAddress {
                    bytes: FixedBytes(address.0.0),
                }),
            ]
            .into(),
        );
        StateValue::Array(vec![chunk0, StateValue::Array(Vec::new().into())].into())
    }

    #[test]
    fn validates_custom_deployment_authority() {
        let first = TestSigner::new(1);
        let second = TestSigner::new(2);
        let authority =
            DidMaintenanceAuthority::for_deployment(vec![first.public_key(), second.public_key()], 2).unwrap();

        assert_eq!(authority.threshold(), 2);
        assert_eq!(authority.counter(), 0);
        assert_eq!(authority.committee().len(), 2);
        assert!(matches!(
            DidMaintenanceAuthority::for_deployment(vec![first.public_key()], 0),
            Err(DidMaintenanceError::InvalidThreshold { .. })
        ));
        assert_eq!(
            DidMaintenanceAuthority::for_deployment(vec![first.public_key(), first.public_key()], 1,),
            Err(DidMaintenanceError::DuplicateCommitteeKey)
        );
    }

    #[test]
    fn rejects_stale_counter_before_signing() {
        let signer = TestSigner::new(3);
        let authority = DidMaintenanceAuthority::new(vec![signer.public_key()], 1, 7).unwrap();
        let error = DidMaintenancePlan::new(state(address(3), authority, []), 6).unwrap_err();
        assert_eq!(error, DidMaintenanceError::StaleCounter { expected: 6, actual: 7 });
    }

    #[tokio::test]
    async fn replacement_is_ordered_remove_then_insert_in_one_update() {
        let signer = TestSigner::new(4);
        let authority = DidMaintenanceAuthority::for_deployment(vec![signer.public_key()], 1).unwrap();
        let entry_point = EntryPointBuf::from(b"update".as_slice());
        let mut plan =
            DidMaintenancePlan::new(state(address(4), authority, [(entry_point.clone(), verifier(1))]), 0).unwrap();
        plan.replace_verifier(entry_point.clone(), verifier(2)).unwrap();

        assert!(matches!(
            &plan.updates()[0],
            SingleUpdate::VerifierKeyRemove(candidate, ContractOperationVersion::V4)
                if candidate == &entry_point
        ));
        assert!(matches!(
            &plan.updates()[1],
            SingleUpdate::VerifierKeyInsert(candidate, ContractOperationVersionedVerifierKey::V4(_))
                if candidate == &entry_point
        ));

        let signed = plan.authorize(&[&signer]).await.unwrap();
        assert_eq!(signed.projected_state().authority().counter(), 1);
        assert!(matches!(
            signed.projected_state().verifier(&entry_point, DidVerifierVersion::V4),
            Some(ContractOperationVersionedVerifierKey::V4(_))
        ));
    }

    #[test]
    fn verifier_slot_can_be_updated_only_once_per_plan() {
        let signer = TestSigner::new(40);
        let authority = DidMaintenanceAuthority::for_deployment(vec![signer.public_key()], 1).unwrap();
        let entry_point = EntryPointBuf::from(b"update".as_slice());
        let mut plan =
            DidMaintenancePlan::new(state(address(40), authority, [(entry_point.clone(), verifier(1))]), 0).unwrap();
        plan.replace_verifier(entry_point.clone(), verifier(2)).unwrap();

        let error = plan.replace_verifier(entry_point.clone(), verifier(3)).unwrap_err();

        assert_eq!(
            error,
            DidMaintenanceError::VerifierSlotAlreadyUpdated {
                entry_point,
                version: DidVerifierVersion::V4,
            }
        );
        assert_eq!(plan.updates().len(), 2, "rejected replacement must not grow the plan");
    }

    #[test]
    fn planner_enforces_explicit_operation_limit() {
        let signer = TestSigner::new(41);
        let authority = DidMaintenanceAuthority::for_deployment(vec![signer.public_key()], 1).unwrap();
        let mut plan = DidMaintenancePlan::new(state(address(41), authority, []), 0).unwrap();
        for index in 0..MAX_DID_MAINTENANCE_OPERATIONS {
            plan.insert_verifier(
                EntryPointBuf::from(format!("entry-{index}").as_bytes()),
                verifier(index as u64),
            )
            .unwrap();
        }

        let error = plan
            .insert_verifier(EntryPointBuf::from(b"one-too-many".as_slice()), verifier(1000))
            .unwrap_err();

        assert_eq!(
            error,
            DidMaintenanceError::TooManyOperations {
                limit: MAX_DID_MAINTENANCE_OPERATIONS,
            }
        );
        assert_eq!(plan.updates().len(), MAX_DID_MAINTENANCE_OPERATIONS);
    }

    #[tokio::test]
    async fn rotation_revokes_old_authority() {
        let old = TestSigner::new(5);
        let new = TestSigner::new(6);
        let authority = DidMaintenanceAuthority::for_deployment(vec![old.public_key()], 1).unwrap();
        let mut rotation = DidMaintenancePlan::new(state(address(5), authority, []), 0).unwrap();
        rotation.rotate_authority(vec![new.public_key()], 1).unwrap();
        let rotated = rotation.authorize(&[&old]).await.unwrap();
        assert_eq!(rotated.projected_state().authority().committee(), &[new.public_key()]);
        assert_eq!(rotated.projected_state().authority().counter(), 1);

        let mut next = DidMaintenancePlan::new(rotated.projected_state().clone(), 1).unwrap();
        next.insert_verifier(EntryPointBuf::from(b"next".as_slice()), verifier(3))
            .unwrap();
        assert_eq!(
            next.clone().authorize(&[&old]).await.unwrap_err(),
            DidMaintenanceError::SignerNotInCommittee
        );
        assert_eq!(
            next.authorize(&[&new])
                .await
                .unwrap()
                .projected_state()
                .authority()
                .counter(),
            2
        );
    }

    #[tokio::test]
    async fn shared_legacy_authority_does_not_couple_did_migrations() {
        let signer = TestSigner::new(7);
        let authority = DidMaintenanceAuthority::for_deployment(vec![signer.public_key()], 1).unwrap();
        let first = state(address(7), authority.clone(), []);
        let second = state(address(8), authority, []);
        let mut first_plan = DidMaintenancePlan::new(first, 0).unwrap();
        let mut second_plan = DidMaintenancePlan::new(second.clone(), 0).unwrap();
        first_plan
            .insert_verifier(EntryPointBuf::from(b"upgrade".as_slice()), verifier(10))
            .unwrap();
        second_plan
            .insert_verifier(EntryPointBuf::from(b"upgrade".as_slice()), verifier(10))
            .unwrap();

        let first_update = first_plan.authorize(&[&signer]).await.unwrap();
        let second_update = second_plan.authorize(&[&signer]).await.unwrap();
        assert_ne!(
            first_update.ledger_update().data_to_sign(),
            second_update.ledger_update().data_to_sign()
        );
        assert_eq!(first_update.projected_state().authority().counter(), 1);
        assert_eq!(second.authority().counter(), 0);
        assert_eq!(second_update.projected_state().authority().counter(), 1);
    }

    #[tokio::test]
    async fn rejects_invalid_and_insufficient_signatures() {
        let first = TestSigner::new(11);
        let second = TestSigner::new(12);
        let authority =
            DidMaintenanceAuthority::for_deployment(vec![first.public_key(), second.public_key()], 2).unwrap();
        let mut plan = DidMaintenancePlan::new(state(address(11), authority, []), 0).unwrap();
        plan.insert_verifier(EntryPointBuf::from(b"insert".as_slice()), verifier(11))
            .unwrap();
        assert_eq!(
            plan.clone().authorize(&[&first]).await.unwrap_err(),
            DidMaintenanceError::InsufficientSignatures {
                signatures: 1,
                threshold: 2,
            }
        );

        let corrupt = TestSigner {
            key: SigningKey::sample(StdRng::seed_from_u64(11)),
            corrupt: true,
        };
        assert_eq!(
            plan.authorize(&[&corrupt, &second]).await.unwrap_err(),
            DidMaintenanceError::InvalidSignature
        );
    }

    #[test]
    fn decodes_authority_counter_and_current_verifiers_from_full_state() {
        let signer = TestSigner::new(13);
        let authority = DidMaintenanceAuthority::new(vec![signer.public_key()], 1, 9).unwrap();
        let entry_point = EntryPointBuf::from(b"resolve".as_slice());
        let current = match verifier(13) {
            ContractOperationVersionedVerifierKey::V4(key) => key,
            _ => unreachable!(),
        };
        let operations: HashMap<EntryPointBuf, ContractOperation, DefaultDB> =
            [(entry_point.clone(), ContractOperation::new(Some(current), None))]
                .into_iter()
                .collect();
        let contract_address = address(13);
        let contract_state = ContractState::new(contract_data(contract_address), operations, authority.to_ledger());
        let mut bytes = Vec::new();
        midnight_serialize::tagged_serialize(&contract_state, &mut bytes).unwrap();

        let decoded = DidMaintenanceState::from_bytes(contract_address, &bytes).unwrap();
        assert_eq!(decoded.authority().counter(), 9);
        assert_eq!(decoded.authority().committee(), authority.committee());
        assert!(matches!(
            decoded.verifier(&entry_point, DidVerifierVersion::V4),
            Some(ContractOperationVersionedVerifierKey::V4(_))
        ));
    }
}
