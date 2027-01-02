# mnemosyne-prof

Heap profiling runtime for the
[Mnemosyne](https://github.com/ryancinsight/mnemosyne) allocator.

```toml
[dependencies]
mnemosyne-prof = "0.9.0-alpha.1"
```

Three facilities, all reached through the `on_alloc` / `on_free` entry points
that the allocator crates call on every allocation and deallocation:

- user alloc/free trace hooks,
- a Poisson heap sampler (`dump_profile`, `Sample`, `StackId`),
- an every-allocation leak detector (`dump_leaks`).

The thread-local hook guard suppresses allocator reentry. If TLS is
unavailable during thread teardown, profiling skips the event, including
free callbacks. In that case a sampled block may remain until reset.

`test_hooks::reset_profiler_for_testing` (with the `test-hooks` feature)
invalidates pending captures and retirements before recycling stack IDs. A
report crossing a reset can be empty. Reset does not wait for user callbacks
already running. The ungated root `reset_profiler_for_testing` is deprecated
and leaves the default build in Mnemosyne 0.16.0.

Licensed under MIT OR Apache-2.0.
