//! Runs generated objects inside this process, without a linker.

use std::ffi::{CStr, CString};
use std::path::Path;

use llvm_sys::core::LLVMCreateMemoryBufferWithMemoryRangeCopy;
use llvm_sys::error::{LLVMDisposeErrorMessage, LLVMErrorRef, LLVMGetErrorMessage};
use llvm_sys::orc2::lljit::*;
use llvm_sys::orc2::*;

/// Loads `objects`, made by [`crate::compile_to_object_for_loading`], against
/// the runtime in `library`, and calls their `main`. Returns its exit code.
///
/// # Safety
///
/// The library and the objects run with all the rights of this process, so
/// they must come from this compiler and be the ones it made.
pub unsafe fn load_and_run(library: &Path, objects: &[Vec<u8>]) -> Result<i32, String> {
    let library = CString::new(library.as_os_str().as_encoded_bytes())
        .map_err(|_| "the path of the runtime has a zero byte".to_owned())?;
    crate::initialize_targets();
    // SAFETY: every reference comes from the calls right before its use, and
    // what they own is never released: the code runs until the process ends.
    let main = unsafe {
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

        for object in objects {
            let buffer = LLVMCreateMemoryBufferWithMemoryRangeCopy(
                object.as_ptr().cast(),
                object.len(),
                c"program".as_ptr(),
            );
            check(LLVMOrcLLJITAddObjectFile(jit, program, buffer))?;
        }
        let mut address = 0;
        check(LLVMOrcLLJITLookup(jit, &mut address, c"main".as_ptr()))?;
        std::mem::transmute::<usize, extern "C" fn() -> i32>(address as usize)
    };
    Ok(main())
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
