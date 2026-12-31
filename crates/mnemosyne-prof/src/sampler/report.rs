use std::collections::HashMap;
use std::fmt::Write as FmtWrite;
use std::io::{BufWriter, Write};

use mnemosyne_core::SampleWeight;

use super::frame_ptr::FramePtr;
use super::store::{ActiveSample, active_sample_snapshot};
use crate::tls::HookGuard;

struct ResolvedSymbol {
    name: String,
    file_path: String,
    line: Option<u32>,
}

fn resolve_cached(cache: &mut HashMap<usize, ResolvedSymbol>, ip: FramePtr) -> &ResolvedSymbol {
    cache.entry(ip.addr()).or_insert_with(|| {
        let mut name = String::new();
        let mut file_path = String::new();
        let mut line = None;
        backtrace::resolve(ip.as_ptr(), |resolved| {
            if let Some(symbol_name) = resolved.name() {
                let _ = write!(name, "{symbol_name}");
            }
            if let Some(path_buf) = resolved.filename() {
                let _ = write!(file_path, "{}", path_buf.to_string_lossy());
            }
            line = resolved.lineno();
        });
        if name.is_empty() {
            let _ = write!(name, "{ip:#x}");
        }
        ResolvedSymbol {
            name,
            file_path,
            line,
        }
    })
}

/// Dumps a folded stack profile of active memory allocations to a file.
///
/// The output uses the standard collapsed stack format:
/// `func1;func2;func3 <bytes>`
///
/// Returns [`std::io::ErrorKind::WouldBlock`] if called reentrantly, matching
/// [`dump_leaks`].
pub fn dump_profile(path: &str) -> std::io::Result<()> {
    let Some(_guard) = HookGuard::enter(false) else {
        return Err(std::io::ErrorKind::WouldBlock.into());
    };
    dump_profile_inner(path)
}

fn dump_profile_inner(path: &str) -> std::io::Result<()> {
    let samples = active_sample_snapshot();
    // Aggregate weights by unique stack pointer slice BEFORE running DWARF
    // resolution, and cache resolved symbols per IP across stacks.
    let mut by_stack: HashMap<*const [FramePtr], (std::sync::Arc<[FramePtr]>, SampleWeight)> =
        HashMap::new();
    for sample in &samples {
        let key = std::sync::Arc::as_ptr(&sample.stack);
        let entry = by_stack
            .entry(key)
            .or_insert_with(|| (std::sync::Arc::clone(&sample.stack), SampleWeight::ZERO));
        entry.1 += sample.size;
    }

    let mut symbol_cache: HashMap<usize, ResolvedSymbol> = HashMap::new();
    let mut folded: HashMap<String, SampleWeight> = HashMap::new();
    for (_, (stack, weight)) in by_stack {
        fold_stack_slice(&stack, weight, &mut symbol_cache, &mut folded);
    }

    let mut file = BufWriter::new(std::fs::File::create(path)?);
    for (stack, bytes) in folded {
        writeln!(file, "{stack} {bytes}")?;
    }
    file.flush()
}

fn fold_stack_slice(
    frames: &[FramePtr],
    weight: SampleWeight,
    symbol_cache: &mut HashMap<usize, ResolvedSymbol>,
    folded: &mut HashMap<String, SampleWeight>,
) {
    let mut stack = String::new();
    for &ip in frames.iter().rev() {
        let symbol = resolve_cached(symbol_cache, ip);
        if is_profiler_internal_symbol(&symbol.name) {
            continue;
        }
        if !stack.is_empty() {
            stack.push(';');
        }
        stack.push_str(&symbol.name);
    }

    if !stack.is_empty() {
        *folded.entry(stack).or_insert(SampleWeight::ZERO) += weight;
    }
}

#[inline]
fn is_profiler_internal_symbol(symbol: &str) -> bool {
    symbol.contains("mnemosyne_prof")
        || symbol.contains("sample_alloc")
        || symbol.contains("on_alloc")
        || symbol.contains("thread_alloc")
        || symbol.contains("mnemosyne_heap::heap::Heap")
        || symbol.contains("backtrace::")
}

/// Dumps all active allocations (representing leaks) with their resolved stacks to a file.
///
/// Returns the number of records written. Returns
/// [`std::io::ErrorKind::WouldBlock`] if called reentrantly, including from
/// an allocation or free callback on the current thread.
pub fn dump_leaks(path: &str) -> std::io::Result<usize> {
    let Some(_guard) = HookGuard::enter(false) else {
        return Err(std::io::ErrorKind::WouldBlock.into());
    };
    dump_leaks_inner(path)
}

fn dump_leaks_inner(path: &str) -> std::io::Result<usize> {
    let samples = active_sample_snapshot();
    let mut file = BufWriter::new(std::fs::File::create(path)?);
    let mut symbol_cache: HashMap<usize, ResolvedSymbol> = HashMap::new();
    write_leak_report_header(&mut file)?;
    for sample in &samples {
        write_leak_sample(&mut file, sample, &mut symbol_cache)?;
    }
    file.flush()?;
    Ok(samples.len())
}

fn write_leak_report_header(file: &mut impl Write) -> std::io::Result<()> {
    writeln!(file, "Mnemosyne Leak Report:")?;
    writeln!(file, "======================")
}

fn write_leak_sample(
    file: &mut impl Write,
    sample: &ActiveSample,
    symbol_cache: &mut HashMap<usize, ResolvedSymbol>,
) -> std::io::Result<()> {
    writeln!(
        file,
        "\nLeak of {} bytes at {:#x}:",
        sample.size.get(),
        sample.ptr
    )?;
    for (idx, &ip) in sample.stack.iter().enumerate() {
        let resolved = resolve_cached(symbol_cache, ip);
        match (resolved.file_path.is_empty(), resolved.line) {
            (false, Some(line)) => writeln!(
                file,
                "  #{idx}: {} ({}:{line})",
                resolved.name, resolved.file_path
            )?,
            (false, None) => {
                writeln!(file, "  #{idx}: {} ({})", resolved.name, resolved.file_path)?
            }
            (true, _) => writeln!(file, "  #{idx}: {}", resolved.name)?,
        }
    }
    Ok(())
}
