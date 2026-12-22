/*
 * mnemosyne.h — C declarations for the Mnemosyne allocator shim.
 *
 * Link against the `mnemosyne-c-shim` cdylib (or interpose it via
 * LD_PRELOAD on Unix / DLL injection on Windows) to route the C
 * allocator family through Mnemosyne.
 *
 * Every function matches the standard C / POSIX contract:
 *
 *   - malloc(0) returns a unique, freeable pointer (not NULL).
 *   - malloc/calloc/realloc/reallocarray/aligned_alloc/memalign/valloc/pvalloc
 *     set errno = ENOMEM on allocation failure or size overflow (and EINVAL on
 *     invalid aligned_alloc/memalign alignment).
 *   - free(NULL) is a no-op; free/realloc/malloc_usable_size check the ADR 0012
 *     chunk registry so unregistered foreign pointers are ignored (or fail
 *     with EINVAL for realloc) rather than causing metadata UB.
 *   - free_sized/free_aligned_sized (C23) delegate to free.
 *   - calloc detects nmemb*size overflow and returns NULL (errno = ENOMEM).
 *   - realloc(NULL, n) == malloc(n); realloc(p, 0) frees p and returns NULL;
 *     reallocarray checks nmemb*size overflow first (errno = ENOMEM).
 *   - aligned_alloc requires `alignment` to be a nonzero power of two
 *     (errno = EINVAL otherwise); non-multiple `size` values are accepted for
 *     glibc/jemalloc/mimalloc/musl parity. Alignments above 2 MiB return NULL
 *     with errno = ENOMEM.
 *   - memalign delegates to aligned_alloc; valloc aligns to the OS page size;
 *     pvalloc rounds size.max(1) up to a page multiple.
 *   - posix_memalign requires `alignment` to be a power of two and at
 *     least sizeof(void*), returning 0 / EINVAL / ENOMEM without modifying
 *     errno. A valid power-of-two `alignment` above 2 MiB yields ENOMEM
 *     (`*memptr` is left untouched).
 *   - malloc_usable_size(NULL) == 0; otherwise returns the block's usable
 *     capacity (or 0 for unregistered foreign pointers).
 *
 * Note: Windows CRT entry points (`_aligned_malloc`, `_aligned_free`, `_msize`,
 * `_recalloc`, `_expand`) are not yet interposed.
 *
 * All pointers returned here must be released with free() (or realloc to
 * size 0); they must NOT be passed to the system free().
 */

#ifndef MNEMOSYNE_H
#define MNEMOSYNE_H

#include <stddef.h> /* size_t */

#ifdef __cplusplus
extern "C" {
#endif

void *malloc(size_t size);
void free(void *ptr);
void free_sized(void *ptr, size_t size);
void free_aligned_sized(void *ptr, size_t alignment, size_t size);
void *calloc(size_t nmemb, size_t size);
void *realloc(void *ptr, size_t new_size);
void *reallocarray(void *ptr, size_t nmemb, size_t size);
void *aligned_alloc(size_t alignment, size_t size);
void *memalign(size_t alignment, size_t size);
void *valloc(size_t size);
void *pvalloc(size_t size);
int posix_memalign(void **memptr, size_t alignment, size_t size);
size_t malloc_usable_size(void *ptr);

/* Mnemosyne Custom Tracing and Profiling APIs */
void mnemosyne_register_alloc_hook(void (*hook)(void *ptr, size_t size));
void mnemosyne_register_free_hook(void (*hook)(void *ptr, size_t size));
void mnemosyne_enable_profiling(size_t sample_interval);
void mnemosyne_disable_profiling(void);
int mnemosyne_is_profiling_enabled(void);
int mnemosyne_dump_profile(const char *path);
/* Deprecated test hook: Mnemosyne 0.16.0 stops exporting it from the default
 * build. */
void mnemosyne_reset_profiler_for_testing(void);

void mnemosyne_enable_leak_detector(void);
void mnemosyne_disable_leak_detector(void);
int mnemosyne_is_leak_detector_enabled(void);
int mnemosyne_dump_leaks(const char *path);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* MNEMOSYNE_H */
