//! Writes one module as several objects at the same time.
//!
//! LLVM compiles one module in one thread, and without optimization every
//! function is compiled alone. Each thread reads the whole module and compiles
//! its share of the functions; the others are only declared in its object.

use std::path::{Path, PathBuf};

use inkwell::memory_buffer::MemoryBuffer;
use inkwell::module::{Linkage, Module};
use inkwell::targets::FileType;
use zirk_diagnostics::DiagnosticResult;

use crate::{CodegenOptimizationLevel, compiler_bug, host_triple, target_machine};

/// Fewer instructions than this take less than starting another thread and
/// reading the module again.
const INSTRUCTIONS_PER_PART: usize = 4_000;

/// Reading the module in one more thread costs as much as it saves.
const MOST_PARTS: usize = 8;

/// Writes `module` next to `output` and returns the objects, `output` first.
/// `name` tells its private symbols from those of the other modules of the
/// program. The module must already be verified for the host.
pub(crate) fn write_objects(
    module: &Module<'_>,
    name: &str,
    output: &Path,
) -> DiagnosticResult<Vec<PathBuf>> {
    let sizes: Vec<usize> = module
        .get_functions()
        .map(|function| {
            function
                .get_basic_block_iter()
                .map(|block| block.get_instructions().count())
                .sum()
        })
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let parts =
        (sizes.iter().sum::<usize>() / INSTRUCTIONS_PER_PART).clamp(1, threads.min(MOST_PARTS));
    if parts == 1 {
        write(module, output)?;
        return Ok(vec![output.to_owned()]);
    }

    share_private_symbols(module, name);
    let owners = distribute(&sizes, parts);
    let code = module.write_bitcode_to_memory();
    let code = code.as_slice();
    let objects: Vec<PathBuf> = (0..parts)
        .map(|part| match part {
            0 => output.to_owned(),
            _ => output.with_extension(format!("{part}.o")),
        })
        .collect();
    std::thread::scope(|scope| {
        let threads: Vec<_> = objects
            .iter()
            .enumerate()
            .map(|(part, object)| {
                let owners = &owners;
                scope.spawn(move || write_part(code, owners, part, object))
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().expect("compile a part of the program"))
            .collect::<DiagnosticResult<Vec<()>>>()
    })?;
    Ok(objects)
}

/// Gives a name that other objects can use to what only this module saw.
fn share_private_symbols(module: &Module<'_>, name: &str) {
    let hidden = |linkage| matches!(linkage, Linkage::Private | Linkage::Internal);
    for global in module.get_globals() {
        if hidden(global.get_linkage()) {
            let own = global.get_name().to_string_lossy().into_owned();
            global.set_name(&format!("{name}..{own}"));
            global.set_linkage(Linkage::External);
        }
    }
    for function in module.get_functions() {
        if hidden(function.get_linkage()) {
            let own = function.get_name().to_string_lossy().into_owned();
            function
                .as_global_value()
                .set_name(&format!("{name}..{own}"));
            function.set_linkage(Linkage::External);
        }
    }
}

/// The part of each function: the largest first, to the part with least work.
fn distribute(sizes: &[usize], parts: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|&function| std::cmp::Reverse(sizes[function]));
    let mut work = vec![0; parts];
    let mut owners = vec![0; sizes.len()];
    for function in order {
        let part = (0..parts).min_by_key(|&part| work[part]).unwrap_or(0);
        owners[function] = part;
        work[part] += sizes[function];
    }
    owners
}

fn write_part(code: &[u8], owners: &[usize], part: usize, object: &Path) -> DiagnosticResult<()> {
    let context = inkwell::context::Context::create();
    let buffer = MemoryBuffer::create_from_memory_range_copy(code, "part");
    let module = Module::parse_bitcode_from_buffer(&buffer, &context)
        .map_err(|error| compiler_bug("could not divide the program", error.to_string()))?;
    // What is available elsewhere is not written in this object.
    for (function, &owner) in module.get_functions().zip(owners) {
        if owner != part && function.count_basic_blocks() > 0 {
            function.set_linkage(Linkage::AvailableExternally);
        }
    }
    if part != 0 {
        for global in module.get_globals() {
            if global.get_initializer().is_some() {
                global.set_linkage(Linkage::AvailableExternally);
            }
        }
    }
    write(&module, object)
}

fn write(module: &Module<'_>, object: &Path) -> DiagnosticResult<()> {
    target_machine(&host_triple(), CodegenOptimizationLevel::None)?
        .write_to_file(module, FileType::Object, object)
        .map_err(|error| compiler_bug("could not write the machine code", error.to_string()))
}
