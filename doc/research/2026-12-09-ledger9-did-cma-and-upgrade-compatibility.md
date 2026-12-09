# Ledger 9 DID maintenance authority and upgrade compatibility

- Date: 2026-12-09
- Midnight Identity tracking: [#125](https://github.com/betsudo/midnight-identity/issues/125)
- Oxid consumer tracking: [#1276](https://github.com/betsudo/oxid/issues/1276)
- Upstream TypeScript tracking: [midnight-did #244](https://github.com/midnightntwrk/midnight-did/issues/244)
- Verdict: maintenance API delivered; a DID 1.0.0 → 1.1.0 same-address
  upgrade remains **conditional** because no 1.1.0 source/artifact pair is
  public as of the observation date.

## Reusable boundary

`midnight-did-runtime::maintenance` wraps Ledger 9's native contract
maintenance transaction without taking custody from applications:

- deployment accepts a public committee and threshold at counter zero;
- `DidMaintenanceState` decodes the live committee, threshold, counter, and
  installed V3/V4 verifier keys from the full tagged `ContractState`; its
  address-bearing indexer read fails closed unless the public DID `id` cell
  matches the requested contract address;
- `DidMaintenancePlan` rejects stale counters and composes bounded verifier
  insertion, removal, ordered remove-then-insert replacement, and committee
  rotation. A plan permits one mutation per entry-point/version slot and is
  capped at 64 Ledger operations;
- `DidMaintenanceSigner` is an asynchronous callback/handle that exposes only
  its public committee key and signs the canonical Ledger envelope. Secret
  key bytes cannot be requested from this API;
- callback signatures are verified locally, matched to distinct committee
  indices, and checked against the live threshold before a Ledger-native
  `MaintenanceUpdate` is returned;
- `Ledger9DidProvider::maintain` owns funding, transaction construction,
  submission, and finality. `LiveBackend` reconciles the receipt with the
  indexer. A projected state is explicitly not finality evidence.

Oxid remains responsible for per-DID key provisioning, protected custody,
user consent, durable submission, and rollout. This library does not persist
private state or maintenance secrets.

## Exact observed artifacts

### Current Rust DID baseline

The current Rust runtime is still based on the upstream **1.0.0-rc1** source,
not the final 1.0.0 tag:

| Component | Exact observation |
| --- | --- |
| Parent repository baseline | `betsudo/midnight-identity@7a445034ac2b5b6aa173b8fbab7147df95db5bb1` |
| Vendored DID source | `midnightntwrk/midnight-did@750268664278c162e9171406983dc45f24bb5be7` (`v1.0.0-rc1`) |
| `did.compact` SHA-256 | `632f34af543924edb185fe9c8eda54aa4ca0503b0b9e8ee3ff06ec470f6d7456` |
| Generated Rust SHA-256 | `cadc976524984608c3473061a411ea38efbbd838d2357916228a541ed046567e` |
| Rust AST compiler/runtime | `betsudo/compact@5a557a47f95de61ec6a28be3e999c3fe99968f45` |
| Ledger graph | `betsudo/midnight-ledger@6fbc2e3900845a858f70eebf8a0deab1d4d3c0d6`, `midnight-ledger-v9=1.0.2` |
| Compact public contract version | `contractVersion = 2` |
| Public ledger layout | 19 declared fields, represented by the established two-chunk Rust state decoder |
| Exported stateful circuits | 12; recorded in `crates/midnight-did-runtime/assets/keys/README.md` |

The compiler/runtime ABI and every coordinated dependency revision remain
recorded in `crates/midnight-did-runtime/assets/rust-compatibility.json`.

### Released upstream 1.0.0

The public upstream release is
[`v1.0.0`](https://github.com/midnightntwrk/midnight-did/releases/tag/v1.0.0):

| Component | Exact observation |
| --- | --- |
| Tag commit | `1a8142ef572990c61235186f59d7820d74085501` |
| `did.compact` SHA-256 | `5b1cda93bc4f2401121fba2d81185324c81f98d45076b18de63047c9313ee7fc` |
| Compact compiler | `0.36.0` |
| ZK manifest asset SHA-256 | `142877346520577c5389bfb4383436c8b3a9c430db1c632332b547f5489f3ad7` |
| ZK archive asset SHA-256 | `1a9be8ae9a3ea21381cd59c3b614d58033492c7ddeb0536f8bf0d497d7ec63a2` |
| Contract package asset SHA-256 | `e8befcd6d24cede0456e49ba35aad4870f6096eba398f931c8fba38472128b2f` |
| Manifest source digest | `bf78f8bfb0a60d3e2bf2303a95a02534c5da0a9c4d21f4e17b07ef27dc420cd6` |
| Manifest circuit count | 12 |

Relative to the vendored rc1 source, final 1.0.0 adds usable-Jubjub-point
refusals in the constructor, controller rotation/recovery, and Schnorr-Jubjub
verification-method insertion. It does not change the declared public ledger
fields, exported circuit names/signatures, `contractVersion = 2`, or witness
function signatures. It does change circuit semantics and therefore the
affected verifier artifacts. The current Rust runtime must not be described as
byte-for-byte final-1.0.0 parity until that source is regenerated and qualified.

## Same-address upgrade analysis

Ledger 9 stores the Compact public state, operation verifier keys, and
maintenance authority in one `ContractState`. `MaintenanceUpdate` is bound to
the existing contract address and replay counter. Replacing verifier keys does
not allocate a new address or rewrite Compact public state.

For an exact artifact pair, a same-address verifier upgrade is supportable
when all of the following hold:

1. the public state layout and `contractVersion` remain decoder-compatible;
2. circuit entry-point names and public input/output signatures remain stable,
   or a versioned compatibility helper is supplied;
3. custody preserves the private controller/recovery state required by the
   unchanged witness interface;
4. the live CMA committee authorizes the canonical maintenance envelope at
   the current counter;
5. all affected verifier keys are replaced with an ordered remove/insert pair
   and the independently resolved state reports the incremented counter;
6. old proofs/authorization and stale maintenance envelopes are refused after
   the update.

The reusable helper for conditions 4–5 is now `DidMaintenancePlan`. It also
supports independent updates for two legacy DIDs that share the same public
CMA: the contract address is part of each signing envelope and each contract
retains its own counter.

### 1.0.0 → 1.1.0 verdict

**Pending exact artifacts.** On 2026-12-09, upstream exposes no `v1.1.0`
release or branch. Upstream `develop` at
`d5f2a945ae9b31681f0ff20367827217db7bfd7a` has no contract-source difference
from the final 1.0.0 tag. Consequently there is no honest 1.1.0 verifier-key,
generated-code, state-layout, or witness pair to test.

When 1.1.0 is published, qualification must record the tag commit, source
hash, compiler revision, generated TypeScript and Rust hashes, each ZKIR and
verifier-key hash, public ledger declarations, `contractVersion`, witness
signatures, and resolver decoding. Tests must begin from serialized 1.0.0
state, preserve private witness state, install the exact new keys at the same
address, execute every changed circuit, independently resolve the result, and
prove refusal of old authority and stale counters. A public-schema change
requires a migration circuit plus versioned decoder; verifier maintenance
alone cannot transform Compact public state.

## Rollback

Before finality, discard the unsigned plan or decline submission. After a
maintenance update finalizes, rollback is another counter-incrementing
maintenance update signed by the **current** committee that reinstalls the
previous qualified verifier keys (and, if explicitly authorized, rotates the
committee again). Never restore a previous counter or submit an old signed
envelope. Applications must retain the previous public artifact manifest and
custody references until post-upgrade resolution and changed-circuit probes
pass.
