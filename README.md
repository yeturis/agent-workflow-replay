# Verified Workflow Replay

Your agent has already shown how to quote shipping: look up the order, calculate the fee, and record the quote. On the next order, run that sequence without asking a planner to rediscover it. If `record_quote` now expects a string fee instead of an integer, stop before writing and return control to the host.

Verified Workflow Replay is a Rust SDK for that boundary. It learns where tool arguments come from in recorded traces, checks the proposed calls against separate examples, and pins the contracts it needs. It compiles to a typed plan, not generated Rust source. Rust 1.88 or newer is required.

```text
recorded traces -> compile bindings -> verify on held-out traces
                                             |
                                             v
authorized input -> pinned reads -> compare all pins and dispatch one write
                                         | drift                 | response lost
                                         v                       v
                                  handoff (no write)      reconcile (no retry)
```

## Run the shipping example

With Rust and Cargo installed:

```sh
cargo run --locked --example shipping
cargo test --locked
cargo run --locked --bin agent-workflow-replay -- verify fixtures/shipping.json
```

`agent-workflow-replay verify` is the offline admission command used by Agent Kit's cross-plugin flow. It returns `verified: true` only when held-out calls match exactly.

No model, hosted service, or credentials are required. The fixture trains on two orders, admits the plan on two different orders, then replays two more that neither stage saw. It also introduces drift twice: once before any tool call, and once after the reads at write dispatch. Both drift attempts stop before writing.

| What the example measures | Result |
|---|---|
| Replay coverage | 2 of 4 offered scenarios complete without a planner. The other two deliberately change a contract. |
| Outcome parity | Both completed replays match every reference call, the exact recorded write, and the final receipt. |
| Cost per successful replay | $0 in billable API charges in this offline fixture. The example also reports local wall time for all attempts divided by completed replays, and one-time admission time separately. |

These are fixture results, not estimates of production coverage or savings. To measure production cost per success, run the planner baseline and replay path on the same input mix. Include tool and model charges, compute, verification amortization, handoffs, and reconciliation in each path's total. Divide by **confirmed** successful outcomes, not attempted writes.

## Use the SDK

1. Pass trusted `Trace` records and `ToolContract`s to `compile`. Each argument must match exactly one varying input or prior result field across the training runs. Ambiguous sources, literals, and transforms are rejected.
2. Call `Candidate::verify` with different, held-out traces. It checks every predicted tool call and its exact arguments against the recordings, using the recorded read results. Verification is offline and never executes the write. Keep the validation data independent; the SDK only checks for identical inputs across splits.
3. Call `VerifiedWorkflow::replay` from an authorized task using a `Runtime` you control. The SDK recognizes four outcomes:

| Outcome | What the host can do |
|---|---|
| `Replayed` | Consume the confirmed result. |
| `Handoff` | Decide whether to replan. The replay did not attempt a write. |
| `WriteRejected` | Honor the backend's denial. Do not retry around it. |
| `WriteOutcomeUnknown` | Reconcile against backend records before writing again. Do not automatically retry or fall back to a planner. |

The plan is in memory. A fresh process can recompile and verify against trusted records before it accepts requests. V1 supports a fixed sequence of side-effect-free reads and one final write, with flat required string, integer, or boolean fields. It does not infer branches, certify business logic, or decide whether an input is in the task's intended domain. The host still owns task selection and authorization.

## The runtime contract

The SDK pins each used tool's version, effect classification, and argument and result schemas. Unrelated tools may change without blocking the plan. A read must dispatch only under its expected contract. At the final write, the backend must compare **all** pinned contracts and dispatch under the same guard. Owners must bump contract versions for semantic changes that do not alter the schema.

The SDK includes `McpRuntime`, a synchronous stdio MCP client, and `replay-mcp`, a synthetic MCP server that owns contracts and write dispatch under one mutex. Run `cargo test --locked --test mcp_boundary` to exercise a real MCP process: successful replay, drift after reads but before the write, and a lost write response. The server exposes `contracts`, `guarded_read`, and `guarded_write`; it is a fixture, not a production service.

Plain MCP `tools/list` followed by `tools/call` is not atomic; a tool can change between the two calls. The adapter calls the backend's dedicated `guarded_write` operation, which must check all pins and dispatch under the same guard. A production integration needs a backend that provides this operation and authorization, plus an operational way to reconcile a lost write response. The SDK does not claim generic MCP servers provide this guarantee.

Related kits: [Agent Audit](https://github.com/yeturis/agent-audit) checks fresh evidence before a write; [Agent Policy Lookup](https://github.com/yeturis/agent-policy-lookup) resolves rules by authority, scope, and time.

[MIT license](LICENSE).
