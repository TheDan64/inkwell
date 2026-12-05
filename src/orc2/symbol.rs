//! The address type of JIT symbols.

use llvm_sys::orc2::LLVMOrcExecutorAddress;

/// An address in the executor process (always the current process for `LLJit`).
pub type ExecutorAddress = LLVMOrcExecutorAddress;
