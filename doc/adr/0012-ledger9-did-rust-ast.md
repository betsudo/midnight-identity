# ADR 0012: Ledger 9 DID Rust AST cohort

- Status: accepted for the DID runtime trial
- Date: 2026-11-16

## Context

`midnight-did` v1.0.0-rc1 moves the TypeScript contract distribution to
Ledger 9 and Compact 0.36.0. The Rust contract is produced by the current Rust
AST compatibility line rather than the released TypeScript compiler. Those are
two different compiler products and their version banners must not be treated
as interchangeable.

The exact Rust source used here is signed commit
`5a557a47f95de61ec6a28be3e999c3fe99968f45` from
`betsudo/compact`. It identifies Compact 0.31.223, language 0.28.0,
TypeScript runtime 0.18.0, runtime ABI 54, IR schema 20, Rust 1.99, and
the Ledger 9.1.0.2 compatibility matrix recorded in
`crates/midnight-did-runtime/assets/rust-compatibility.json`.

## Decision

The original migration was DID-only. The 2026-11-30 compiler refresh also
regenerates the existing VC Core, DID-binding, and DigitalPassport Rust
products from their already-pinned sources without changing their semantics:

- generated DID Rust and all twelve ZKIR sources are regenerated from the
  v1.0.0-rc1 contract source;
- the DID runtime uses `midnight-compact-runtime` 0.2.0 from the exact compiler
  revision and a single coordinated source graph at
  `betsudo/midnight-ledger@6fbc2e3900845a858f70eebf8a0deab1d4d3c0d6`
  plus `betsudo/midnight-zk@bca8db4d9e2c1ecaa5d1db5ba7a201935b6c6c8a`;
- that graph supplies `midnight-ledger-v9=1.0.2`,
  `midnight-storage=3.1.0`, and `midnight-transient-crypto=3.1.0` without
  mixing registry copies of the same Ledger 9 packages;
- ZKIR sources are parsed with `midnight-zkir=3.2.1` from
  `betsudo/midnight-zkir@3377ad9e48741f60e0aa17010b6f23e34223d906`;
  the Ledger-private ZKIR v2 boundary remains `2.2.0` at the same Ledger
  revision and never crosses the DID crate API;
- generated code is included at crate root because its references are
  intentionally crate-root-relative, while `contract` preserves a namespaced
  re-export;
- controller/recovery authorization signing is ported onto Ledger 9 curve
  types inside the DID runtime; the shared Ledger 8 helper remains unchanged
  for VC, and curve objects never cross the revision boundary;
- indexer and resolver fixtures are regenerated from two signed state changes
  and serialized with the Ledger 9 `contract-state[v8]` tag;
- `LiveBackend` accepts provider ports that must execute generated code and
  construct a real positive-fee Ledger 9 transaction. A `DidContractCall`
  envelope is never itself a production transaction;
- the Ledger 8-specific wallet, proof, node, transaction, and generated-executor
  DTOs are removed from the public runtime API. `Ledger9DidProvider` is the
  documented Ledger 9 replacement boundary; a concrete funded implementation
  remains tracked by issue #9;
- VC and Passport retain their existing contract and package pins. Their three
  committed Rust bindings are byte-for-byte unchanged under the refreshed
  compiler, so the existing drift gate remains reproducible.

The official Ledger 9 package may retain older proof/transient packages as
private compatibility implementation details. They are permitted only inside
that package's dependency cone; first-party DID APIs expose the Ledger 9
runtime types and do not exchange objects across ledger eras.

## DID deployment semantics

Ledger 9 DIDs are new deployments at new contract addresses. There is no
in-place Ledger 8 state upgrade. The generated constructor preserves the
TypeScript rules: controller and recovery authority keys are custody-owned,
must be distinct, timestamps are witnessed, and the identifier comes from
`kernel.self()`.

## Contract maintenance authority boundary

Ledger 9 contract maintenance is exposed through the reusable
`midnight-did-runtime::maintenance` API. A deployment may supply public
committee keys and a threshold, while secret keys remain behind asynchronous
signer handles. The runtime can inspect the live committee, replay counter,
and installed verifier keys; compose bounded insert, remove, ordered
remove/insert replacement, and authority-rotation updates; and locally check
threshold signatures before passing the Ledger-native update to an injected
provider. The provider remains responsible for funding, consent, submission,
finality, and custody.

Maintenance reads use an address-bearing indexer port and independently match
the requested contract address to the DID `id` cell before exposing authority
state. Plans allow one mutation per entry-point/version slot and at most 64
Ledger operations, so repeated replacement cannot grow a signing envelope
without bound.

Verifier maintenance preserves the contract address but cannot migrate an
incompatible Compact public-state schema. Exact release-to-release
qualification and rollback rules are recorded in
`doc/research/2026-12-09-ledger9-did-cma-and-upgrade-compatibility.md`.

## Qualification and limits

Local arm64 qualification covers constructor layout, controller/recovery
separation refusal, a signed stateful `setAlsoKnownAs` operation, replayable
public VM recording, stale replay refusal, state decoding, compatibility
receipt assertions, and parsing all twelve ZKIR v3 sources.

This does not by itself qualify a proof server, funded standalone transaction,
or native Linux release. A concrete `Ledger9DidProvider` must still supply
custody, proving keys, positive-fee balancing, proof generation, node finality,
and independent indexer reconciliation before live support is claimed.

The repository's WASM-clean crates compile on `wasm32-unknown-unknown`; the DID
runtime remains a native-only crate. The coordinated Ledger 9.1.0.2 source
graph incorporates the storage correction from `betsudo/midnight-ledger#42`:
`midnight-storage=3.1.0` excludes `sysinfo` from normal builds and confines it
to `stress-test`. Consequently the DID runtime dependency cone is checked for
both `aarch64-apple-ios-sim` and `aarch64-linux-android` using Rust 1.99. The
external-consumer smoke test proves that a fresh Git consumer receives the
same immutable graph with no application-root ZK patch table. The patch-free
ZK source graph carries `blake2b_halo2` and `sha3-circuit` with the coordinated
`midnight-curves` and `midnight-proofs` packages, while the generated consumer
retains only the exact Ledger and ZKIR source selectors it actually needs.

The 2026-11-16 local arm64 receipt passed exact DID regeneration, workspace
formatting, lint with warnings denied, all repository tests (678 first-party
and 10 feature-complete VC-family tests), the 87% coverage gate at 91.26%, the
WASM-clean package check, and `nix flake check --no-build`. The VC regeneration
comparison remains semantically unchanged. Stable Rust 1.99 moves
`std::marker::PhantomData` below the generated glob import because the
repository's nightly-only import grouping options are ignored; the committed
bindings now include that two-line formatting normalization so local and hosted
drift checks agree.

Native Linux remains a hosted qualification. A fresh proof receipt on the
matching Compact source qualifies `deactivate` with a distinct positive fee,
independent verification, state application, and replay refusal. Of the twelve
exported stateful circuits, all ZKIR v3 sources parse and the repository also
executes `setAlsoKnownAs` through the generated Rust VM; the other circuits are
compile/lifecycle-qualified only and are not claimed as proof-qualified.

## 2026-11-30 compiler refresh

Issue #123 advances the signed Rust AST compiler/runtime source from
`d6513a24debac14d43a8199460d9dc2c6d9af2b1` to
`5a557a47f95de61ec6a28be3e999c3fe99968f45`, the merge of
`betsudo/compact#801` and exact head of `codex/rust-backend-ast` at
qualification time. The compiler banner advances from 0.31.215 to 0.31.223
and the Rust backend package from 0.2.0 to 0.3.0. The runtime crate remains
0.2.0 with ABI 54, IR schema 20, Rust 1.99, and the same Ledger 9.1.0.2,
Midnight ZK, and ZKIR revisions.

Re-running the repository-owned generators changed no DID generated Rust, no
DID ZKIR artifact, and no VC generated Rust. The generated compatibility
receipt changes only to identify the refreshed compiler/runtime source files.
The twelve unchanged DID ZKIR sources total 127,379 bytes. Cargo metadata
resolves both `midnight-compact-runtime` packages from one exact Compact source
revision. These are reproducibility observations, not proof-performance or
live-deployment claims.

## Rollback

Rollback of the 2026-11-30 refresh means restoring
`d6513a24debac14d43a8199460d9dc2c6d9af2b1`, its lock entries, and its generated
compatibility receipt. Rollback of the original migration means reverting its
generated artifacts.
Ledger 9 state must not be decoded or submitted through the former Ledger 8
runtime, and a deployed Ledger 9 DID cannot be downgraded in place. VC and
Passport contract semantics require no separate rollback because their sources
and generated Rust products are unchanged.
