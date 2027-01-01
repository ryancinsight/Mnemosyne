# Mnemosyne Loom models

Run from the repository root.

```sh
cargo test --locked --manifest-path verification/loom/Cargo.toml --release
```

This workspace compiles the allocator core library directly from its production
source with instrumented atomics. The free-list and segment ownership models
exercise that library. The tagged-stack model uses a reduced set of nodes.
The allocator packages and downstream consumers resolve their dependencies
independently of this test workspace.

The shared-owner model imports the facade's production count transitions.
It exercises competing release, clone, visibility and overflow. Run the
`shared_owner` integration test in the facade for actual allocation and drop.
