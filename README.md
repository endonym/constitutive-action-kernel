# Constitutive action kernel

**Keep permission attached to the action.**

When an agent acts for people, authority is assessed against the exact change proposed. This Rust kernel binds a proposed effect to the applicable conditions and returns one of four reasoned admission decisions: `Permitted`, `Prevented`, `DecisionRequired` or `Indeterminate`. A host can address a failed condition or obtain a required decision and re-evaluate; a changed effect needs a fresh proposal. The host reserves dispatch, performs admitted effects through a controlled adapter, and records the outcome. An action the governing conditions prevent does not cross that effect boundary.

> For example, Alice's agent proposes assigning a task to Bob. The application's profile requires Bob to accept those exact terms. Without his acceptance the board stays unchanged. After he accepts, substituting Carol requires a fresh decision. Permission for Bob's assignment does not transfer to Carol's.

This gives a host a common action contract for:

- Binding required acceptance and assessed conditions to an exact proposal.
- Keeping missing decisions, prevention and insufficient evidence visible.
- Distinguishing permission from a confirmed, failed or uncertain execution outcome.

## Run the annotated demonstration

From the root of a local checkout, with **Rust 1.99 or later** installed:

```sh
cargo run --locked --example v1_task_reassignment
```

The example uses scripted agent proposals and an in-memory task board so you can inspect each proposal, decision and state change together. Rust 1.99 is the currently tested and declared minimum. The first run resolves the pinned dependencies. Add `--offline` after they have been cached.

The program prints an explanation, the board before and after each step, and any adapter receipt. These are its six checkpoints:

```text
1. Before Bob accepts: DecisionRequired
2. Acceptance attributed to Bob: Permitted
3. The proposal substitutes Carol: DecisionRequired
4. The adapter applies Bob's assignment: Permitted
5. A retry returns the same occurrence: Permitted
6. Effective withdrawal prevents dispatch: Prevented
```

Follow the board state as well as the gate decision:

| Step | What you observe | Why it matters |
| --- | --- | --- |
| Before acceptance | Alice remains assigned at revision 3; receipt is `NotDispatched`. | A missing required decision does not become permission. |
| Attributed acceptance | The decision becomes `Permitted`; the board is still at revision 3. | Permission and execution are separate steps. |
| Changed recipient | A fresh decision for Carol is `DecisionRequired`; dispatch using Bob's earlier admission is rejected. | A changed proposal needs its own acceptance. |
| Actual execution | The adapter assigns Bob at revision 4 and reports `board:project:greenhouse:task-7:revision:4`. | Only the adapter makes the admitted change real. |
| Retry | The saved receipt, its original `Permitted` decision and the same occurrence return; revision remains 4. No fresh permission is issued. | The demonstration's in-memory replay map prevents a second mutation. |
| Effective withdrawal | A **separate run** begins again at revision 3. Revocation takes effect before dispatch: the gate is `Prevented`, the old admission is rejected, and no change occurs. | Withdrawal can prevent future dispatch; it does not undo the first run's confirmed occurrence. |

Read the [example source](examples/v1_task_reassignment.rs) alongside the output. It constructs the effect from typed task fields, creates host-owned assessments, records a response attributed to Bob for the exact terms, and lets the board adapter perform the change. Try changing `changed.to` to another recipient and rerun: the earlier response cannot authorise the changed assignment.

For a machine-readable transcript of the **same kernel and adapter calls**:

```sh
cargo run --locked --example v1_task_reassignment -- --demo-json
```

The JSON includes decisions, action bindings, before/after board states and receipts. It is produced by the same Rust example, so a walkthrough can display the actual calls and results.

### Two sources of authority

The first example locates an assignment's authority in the assignee's commitment. A second example contrasts that with a board whose rules are fused with its manager's control:

```sh
cargo run --locked --example v1_authority_sources
```

Bob holds task-7 at revision 4, due 2026-12-01. Charlie manages the board, and every proposal carries his signature, which the demonstration host asserts by name. Two separate runs start from that state and differ only in the host's gate profile. Under manager control, the profile requires Charlie's signature and a current task. Under commitment, it also requires acceptance from the person the change binds, for the exact terms they would bear: who holds the task and its deadline. The kernel API calls that commitment an acceptance.

```text
1. Manager control: Charlie moves task-7 to Carol: Permitted
2. Manager control: Charlie brings the deadline forward: Permitted
3. Commitment: the same signed move is held: DecisionRequired
4. Commitment: Carol accepts the exact terms: Permitted
5. Commitment: Charlie's deadline change is held: DecisionRequired
6. Commitment: Carol refuses the variation: Prevented
7. Commitment: Carol accepts a different variation: Permitted
```

| Change | Manager control | Commitment |
| --- | --- | --- |
| Charlie moves task-7 from Bob to Carol | Takes effect on his signature alone; Carol is assigned at revision 5 without being asked. | Held until Carol accepts the task's exact terms, then applied at revision 5. |
| Charlie brings the deadline forward to 2026-11-24 | Takes effect on his signature alone at revision 6. The host does not record a response from Carol, because the profile has no place for one. | Held: Carol's acceptance covered terms due 2026-12-01. Her refusal makes the change `Prevented`, and the accepted terms stand. |
| Charlie proposes 2026-11-28 instead | — | Carol accepts this variation; the adapter applies it at revision 6. |

Both runs use the same kernel, asserted signer and adapter. `--demo-json` prints the same steps as a transcript.

### Named parties and ordinary signatures

The task-board examples name their participants without authenticating them. A third example checks the names. It needs no anonymous credentials, Proof of Honesty or Rulebooks: a directory says which public key belongs to whom, and the host verifies each Ed25519 signature against it.

```sh
cargo run --locked --example v1_signed_booking
```

Alice wants two nights in Lisbon, with free cancellation, and to be asked above €200 a night. She signs those terms once, and her agent carries them to each hotel. Each hotel signs its own terms, commits to Alice's, and checks both at its own desk before a booking takes effect.

```text
1. Hotel A, €180, free cancellation: Permitted
2. Hotel B, €220, free cancellation: DecisionRequired
3. The agent says yes in Alice's name: DecisionRequired
4. Alice says yes to €220: Permitted
5. Hotel B raises the price to €240: DecisionRequired
6. Hotel C, €150, non-refundable: Prevented
7. A €900 suite, on altered terms: Indeterminate
```

The agent holds no key of Alice's, so it can carry her terms but cannot change them or answer for her. Her yes to €220 does not cover €240. The hotels are alternatives, each shown in a separate run: their desks share no records, so a limit across bookings is outside this example. `--demo-json` prints the same steps with the public keys and signatures.

### Demonstration setup

The two task-board examples run on an in-memory demonstration host that asserts what a deployed host would check, so the decision path stays visible. It names participants without authenticating them, attributes responses by name, asserts Charlie's signature without verifying it, marks its own evidence verified, and keeps its replay map in memory. The signed-booking example verifies signatures, and asserts the directory, the card and the storage. Each example prints this list after its run, and its `--demo-json` transcript carries it in a `simulated` field. A deployed host authenticates those inputs and provides durable reservation, recovery and capability isolation. The [host integration guide](docs/host-integration.md) specifies the operating protocol.

Import the API as `constitutive_action::v1`. After running the example, follow the [host integration guide](docs/host-integration.md), then [test your integration](docs/host-conformance.md). Use the [contract](docs/contract.md) and [threat model](docs/threat-model.md) as references.

## Architecture

Your application defines the rules an action must satisfy and the exact operation being proposed. The Kernel evaluates those inputs; your adapter performs the permitted operation. The adapter holds the credentials or access needed to change the resource. Different applications can use the same action boundary while choosing their own rules, evidence sources and resources. [Deciding whether to build on the Kernel](docs/adopting.md) describes the problems it closes, the work it hands to the host and when it is the wrong tool.

Natural-language agreements express commitments that execution checks may only partly capture. `Permitted` means the proposed action passed the required checks on the supplied evidence. An authorised action can still reflect a misunderstanding or cause harm. The host retains the governing terms, attributed assessments and execution evidence so participants can assess responsibility and revise the activity’s rules.

The action boundary does not require Proof of Honesty or Rulebooks. A host can use existing institutional identity, standing and authority records; where standing credentials are required, these may include Proof of Honesty. Standing does not by itself authorise an action. The kernel binds the resulting decision to the exact proposal; the host authenticates and assesses the inputs, controls dispatch, and retains evidence of the outcome. The [contract](docs/contract.md) and [threat model](docs/threat-model.md) define this division of responsibility.

## Implemented API

At `0.1.0`, the [v1 API](src/v1.rs) records the exact proposed operation, the conditions to check, the evidence used and the required consent. It distinguishes a request to revoke authority from a revocation that has taken effect, and checks that decisions and receipts refer to the same action. A profile must list required conditions or explicitly allow an open policy. Your application authenticates and verifies inputs, durably reserves each execution attempt and checks the outcome against the adapter or external service.

The [host integration guide](docs/host-integration.md) maps the API to persistence, adapter and recovery responsibilities. The [task-reassignment example](examples/v1_task_reassignment.rs) illustrates the API with an in-memory host; the [authority-sources example](examples/v1_authority_sources.rs) runs the same task under manager control and under commitment; the [signed-booking example](examples/v1_signed_booking.rs) verifies named parties' signatures on their terms and answers.

Rust hosts run the [host conformance probe](docs/host-conformance.md) against their own persistence and adapter path. Alongside the in-memory reference, [integration evidence](docs/integration-evidence.md) covers the durable local mock-effect host of the Activity Field Container (TGC-Demo), including process-crash recovery.

## Verify the local checkout

```sh
cargo test --locked --all-targets
```

This runs the kernel tests, wire fixtures, host-conformance tests and the examples' tests. `cargo test --locked --all-targets --offline` works once the pinned dependencies are cached. The repository tracks `Cargo.lock` to reproduce its examples and tests; consumers resolve this library through their own lockfiles.

## Distribution

The source is available from this checkout. TGC-Demo vendors a fingerprinted source snapshot. The `tgc-demo-kernel-v1` tag identifies the original demo baseline, not a versioned package release. The current evaluated demo includes later reviewed fixes not covered by that tag; the demo's source fingerprints identify its vendored working tree. See the [demo's evaluation evidence](https://thegenerativecommons.org/delegated-authority/evaluate.html). No versioned package release has been published to a registry.

The source is licensed under the [MIT License](LICENSE). [∀ — Kernel Manifest](MANIFEST.md) describes this repository's control boundary. The licence does not require an operating host to publish its own, but the parties to an activity can, by committing only to hosts that do. `publish = false` disables publication to a Rust package registry; it does not restrict source distribution under the licence.
