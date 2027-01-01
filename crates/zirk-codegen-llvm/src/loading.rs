//! Runs generated objects inside this process, without a linker.

use std::ffi::{CStr, CString};
use std::path::Path;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use llvm_sys::core::LLVMCreateMemoryBufferWithMemoryRangeCopy;
use llvm_sys::error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage};
use llvm_sys::orc2::lljit::*;
use llvm_sys::orc2::*;

/// A program that was loaded.
pub struct Program {
    jit: LLVMOrcLLJITRef,
    main: extern "C" fn() -> i32,
}

// SAFETY: the library locks what it has, and any thread may call it.
unsafe impl Send for Program {}
unsafe impl Sync for Program {}

/// The code that a function has to have from now on.
pub struct Replacement {
    /// The symbols that [`crate::FunctionCode::symbols`] gives.
    pub slot: String,
    pub code: String,
}

/// Why nothing was replaced.
pub enum Refused {
    /// The function at this place ran while the program started, and would
    /// not run again.
    Ran(usize),
    Failed(String),
}

/// What the slot of a function has. The generated code reads both while this
/// writes the first.
#[repr(C)]
struct Slot {
    code: AtomicUsize,
    /// What the program was doing when the function first ran, or zero.
    phase: AtomicU8,
}

/// The program was already serving when the function first ran.
const SERVING: u8 = 2;

impl Program {
    pub fn run(&self) -> i32 {
        (self.main)()
    }

    /// Loads `objects` beside the ones that are there, and then makes every
    /// function of `replacements` run its new code from its next call. All of
    /// them change, or none.
    ///
    /// # Safety
    ///
    /// The objects come from this compiler, for this program with the same
    /// types, globals and signatures.
    pub unsafe fn replace(
        &self,
        objects: &[Vec<u8>],
        replacements: &[Replacement],
    ) -> Result<(), Refused> {
        // SAFETY: the caller answers for the objects, and the names are of
        // the slots and the functions that they define. A slot is never
        // released.
        unsafe {
            add(self.jit, objects).map_err(Refused::Failed)?;
            let mut found = Vec::with_capacity(replacements.len());
            for (place, replacement) in replacements.iter().enumerate() {
                let slot = find(self.jit, &replacement.slot).map_err(Refused::Failed)?;
                let code = find(self.jit, &replacement.code).map_err(Refused::Failed)?;
                let slot = &*(slot as *const Slot);
                if !matches!(slot.phase.load(Ordering::Acquire), 0 | SERVING) {
                    return Err(Refused::Ran(place));
                }
                found.push((slot, code));
            }
            for (slot, code) in found {
                slot.code.store(code, Ordering::Release);
            }
        }
        Ok(())
    }
}

/// Loads `objects`, made by [`crate::Parts`], against the runtime in
/// `library`.
///
/// # Safety
///
/// The library and the objects run with all the rights of this process, so
/// they must come from this compiler and be the ones it made.
pub unsafe fn load(library: &Path, objects: &[Vec<u8>]) -> Result<Program, String> {
    let library = CString::new(library.as_os_str().as_encoded_bytes())
        .map_err(|_| "the path of the runtime has a zero byte".to_owned())?;
    crate::initialize_targets();
    // SAFETY: every reference comes from the calls right before its use, and
    // what they own is never released: the code runs until the process ends.
    unsafe {
        let mut jit = std::ptr::null_mut();
        check(LLVMOrcCreateLLJIT(&mut jit, std::ptr::null_mut()))?;
        let program = LLVMOrcLLJITGetMainJITDylib(jit);
        let prefix = LLVMOrcLLJITGetGlobalPrefix(jit);

        // The runtime goes first, and the system answers for the rest.
        let mut runtime = std::ptr::null_mut();
        check(LLVMOrcCreateDynamicLibrarySearchGeneratorForPath(
            &mut runtime,
            library.as_ptr(),
            prefix,
            None,
            std::ptr::null_mut(),
        ))?;
        LLVMOrcJITDylibAddGenerator(program, runtime);
        let mut system = std::ptr::null_mut();
        check(LLVMOrcCreateDynamicLibrarySearchGeneratorForProcess(
            &mut system,
            prefix,
            None,
            std::ptr::null_mut(),
        ))?;
        LLVMOrcJITDylibAddGenerator(program, system);

        add(jit, objects)?;
        let main = std::mem::transmute::<usize, extern "C" fn() -> i32>(find(jit, "main")?);
        Ok(Program { jit, main })
    }
}

unsafe fn add(jit: LLVMOrcLLJITRef, objects: &[Vec<u8>]) -> Result<(), String> {
    for object in objects {
        // SAFETY: the buffer is a copy, which the library takes.
        unsafe {
            let buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy(
                object.as_ptr().cast(),
                object.len(),
                c"program".as_ptr(),
            );
            let program = LLVMOrcLLJITGetMainJITDylib(jit);
            check(LLVMOrcLLJITAddObjectFile(jit, program, buffer))?;
        }
    }
    Ok(())
}

/// The address of `symbol`, once everything it needs is ready.
unsafe fn find(jit: LLVMOrcLLJITRef, symbol: &str) -> Result<usize, String> {
    let name = CString::new(symbol).map_err(|_| "a symbol has a zero byte".to_owned())?;
    let mut address = 0;
    // SAFETY: the name lives until the call returns.
    unsafe { check(LLVMOrcLLJITLookup(jit, &mut address, name.as_ptr()))? };
    Ok(address as usize)
}

fn check(error: LLVMErrorRef) -> Result<(), String> {
    if error.is_null() {
        return Ok(());
    }
    // SAFETY: an error that is not null is taken here, once, and its message
    // is a C string that lives until it is disposed of.
    unsafe {
        let message = LLVMGetErrorMessage(error);
        let text = CStr::from_ptr(message).to_string_lossy().into_owned();
        LLVMDisposeErrorMessage(message);
        Err(text)
    }
}
