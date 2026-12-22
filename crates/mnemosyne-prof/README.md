# mnemosyne-prof

Heap profiling runtime for the
[Mnemosyne](https://github.com/ryancinsight/mnemosyne) allocator.

```toml
[dependencies]
mnemosyne-prof = "0.4.0"
```

Three facilities, all reached through the `on_alloc` / `on_free` entry points
that the allocator crates call on every allocation and deallocation:

- user alloc/free trace hooks,
- a Poisson heap sampler (`dump_profile`, `Sample`, `StackId`),
- an every-allocation leak detector (`dump_leaks`).

The thread-local hook guard suppresses allocator reentry. If TLS is
unavailable during thread teardown, profiling skips the event, including
free callbacks. In that case a sampled block may remain until reset.

`reset_profiler_for_testing` invalidates pending captures and retirements
before recycling stack IDs. A report crossing a reset can be empty. Reset
does not wait for user callbacks already running.

Licensed under MIT OR Apache-2.0.
