use llvm_sys::target_machine::{
    LLVMAddAnalysisPasses, LLVMCodeGenFileType, LLVMCodeModel, LLVMCreateTargetMachine, LLVMDisposeTargetMachine,
    LLVMGetDefaultTargetTriple, LLVMGetFirstTarget, LLVMGetNextTarget, LLVMGetTargetDescription, LLVMGetTargetFromName,
    LLVMGetTargetFromTriple, LLVMGetTargetMachineCPU, LLVMGetTargetMachineFeatureString, LLVMGetTargetMachineTarget,
    LLVMGetTargetMachineTriple, LLVMGetTargetName, LLVMRelocMode, LLVMSetTargetMachineAsmVerbosity,
    LLVMTargetHasAsmBackend, LLVMTargetHasJIT, LLVMTargetHasTargetMachine, LLVMTargetMachineEmitToFile,
    LLVMTargetMachineEmitToMemoryBuffer, LLVMTargetMachineRef, LLVMTargetRef,
};
use llvm_sys::target_machine::{LLVMCreateTargetDataLayout, LLVMOpaqueTargetMachine, LLVMTarget};
#[llvm_versions(18..)]
use llvm_sys::target_machine::{
    LLVMCreateTargetMachineOptions, LLVMCreateTargetMachineWithOptions, LLVMDisposeTargetMachineOptions,
    LLVMOpaqueTargetMachineOptions, LLVMTargetMachineOptionsRef, LLVMTargetMachineOptionsSetABI,
    LLVMTargetMachineOptionsSetCPU, LLVMTargetMachineOptionsSetCodeGenOptLevel, LLVMTargetMachineOptionsSetCodeModel,
    LLVMTargetMachineOptionsSetFeatures, LLVMTargetMachineOptionsSetRelocMode,
};
use std::sync::{LazyLock, RwLock};

use crate::OptimizationLevel;
use crate::data_layout::DataLayout;
use crate::memory_buffer::MemoryBuffer;
use crate::module::Module;
#[allow(deprecated)]
use crate::passes::PassManager;
use crate::support::{LLVMString, assert_niche, to_c_str};

use std::default::Default;
use std::ffi::CStr;
use std::fmt;
use std::path::Path;
use std::ptr::{self, NonNull};

#[derive(Default, Debug, PartialEq, Eq, Copy, Clone)]
pub enum CodeModel {
    #[default]
    Default,
    JITDefault,
    Small,
    Kernel,
    Medium,
    Large,
}

impl From<CodeModel> for LLVMCodeModel {
    fn from(value: CodeModel) -> Self {
        match value {
            CodeModel::Default => LLVMCodeModel::LLVMCodeModelDefault,
            CodeModel::JITDefault => LLVMCodeModel::LLVMCodeModelJITDefault,
            CodeModel::Small => LLVMCodeModel::LLVMCodeModelSmall,
            CodeModel::Kernel => LLVMCodeModel::LLVMCodeModelKernel,
            CodeModel::Medium => LLVMCodeModel::LLVMCodeModelMedium,
            CodeModel::Large => LLVMCodeModel::LLVMCodeModelLarge,
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq, Copy, Clone)]
pub enum RelocMode {
    #[default]
    Default,
    Static,
    PIC,
    DynamicNoPic,
}

impl From<RelocMode> for LLVMRelocMode {
    fn from(value: RelocMode) -> Self {
        match value {
            RelocMode::Default => LLVMRelocMode::LLVMRelocDefault,
            RelocMode::Static => LLVMRelocMode::LLVMRelocStatic,
            RelocMode::PIC => LLVMRelocMode::LLVMRelocPIC,
            RelocMode::DynamicNoPic => LLVMRelocMode::LLVMRelocDynamicNoPic,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum FileType {
    Assembly,
    Object,
}

impl FileType {
    fn as_llvm_file_type(&self) -> LLVMCodeGenFileType {
        match *self {
            FileType::Assembly => LLVMCodeGenFileType::LLVMAssemblyFile,
            FileType::Object => LLVMCodeGenFileType::LLVMObjectFile,
        }
    }
}

// TODO: Doc: Base gets you TargetMachine support, machine_code gets you asm_backend
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InitializationConfig {
    pub asm_parser: bool,
    pub asm_printer: bool,
    pub base: bool,
    pub disassembler: bool,
    pub info: bool,
    pub machine_code: bool,
}

impl Default for InitializationConfig {
    fn default() -> Self {
        InitializationConfig {
            asm_parser: true,
            asm_printer: true,
            base: true,
            disassembler: true,
            info: true,
            machine_code: true,
        }
    }
}

#[derive(Eq)]
pub struct TargetTriple {
    pub(crate) triple: LLVMString,
}

impl TargetTriple {
    pub unsafe fn new(triple: LLVMString) -> TargetTriple {
        TargetTriple { triple }
    }

    pub fn create(triple: &str) -> TargetTriple {
        let c_string = to_c_str(triple);

        TargetTriple {
            triple: LLVMString::create_from_c_str(&c_string),
        }
    }

    pub fn as_str(&self) -> &CStr {
        unsafe { CStr::from_ptr(self.as_ptr()) }
    }

    pub fn as_ptr(&self) -> *const ::libc::c_char {
        self.triple.as_ptr()
    }
}

impl PartialEq for TargetTriple {
    fn eq(&self, other: &TargetTriple) -> bool {
        self.triple == other.triple
    }
}

impl fmt::Debug for TargetTriple {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "TargetTriple({:?})", self.triple)
    }
}

impl fmt::Display for TargetTriple {
    fn fmt(&self, f: &mut fmt::Formatter) -> Result<(), fmt::Error> {
        write!(f, "TargetTriple({:?})", self.triple)
    }
}

static TARGET_LOCK: LazyLock<RwLock<()>> = LazyLock::new(|| RwLock::new(()));

// NOTE: Versions verified as target-complete: 3.6, 3.7, 3.8, 3.9, 4.0
#[repr(transparent)]
#[derive(Debug, Eq, PartialEq)]
pub struct Target {
    target: NonNull<LLVMTarget>,
}
const _: () = assert_niche::<Target>();

impl Target {
    pub unsafe fn new(target: LLVMTargetRef) -> Self {
        assert!(!target.is_null());

        Target {
            target: unsafe { NonNull::new_unchecked(target) },
        }
    }

    /// Acquires the underlying raw pointer belonging to this `Target` type.
    pub fn as_mut_ptr(&self) -> LLVMTargetRef {
        self.target.as_ptr()
    }

    // REVIEW: Should this just initialize all? Is opt into each a good idea?
    #[cfg(feature = "target-x86")]
    pub fn initialize_x86(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeX86AsmParser, LLVMInitializeX86AsmPrinter, LLVMInitializeX86Disassembler,
            LLVMInitializeX86Target, LLVMInitializeX86TargetInfo, LLVMInitializeX86TargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86Target() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86TargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86AsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86AsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86Disassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeX86TargetMC() };
        }
    }

    #[cfg(feature = "target-arm")]
    pub fn initialize_arm(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeARMAsmParser, LLVMInitializeARMAsmPrinter, LLVMInitializeARMDisassembler,
            LLVMInitializeARMTarget, LLVMInitializeARMTargetInfo, LLVMInitializeARMTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeARMTargetMC() };
        }
    }

    #[cfg(feature = "target-mips")]
    pub fn initialize_mips(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeMipsAsmParser, LLVMInitializeMipsAsmPrinter, LLVMInitializeMipsDisassembler,
            LLVMInitializeMipsTarget, LLVMInitializeMipsTargetInfo, LLVMInitializeMipsTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMipsTargetMC() };
        }
    }

    #[cfg(feature = "target-aarch64")]
    pub fn initialize_aarch64(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeAArch64AsmParser, LLVMInitializeAArch64AsmPrinter, LLVMInitializeAArch64Disassembler,
            LLVMInitializeAArch64Target, LLVMInitializeAArch64TargetInfo, LLVMInitializeAArch64TargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64Target() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64TargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64AsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64AsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64Disassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAArch64TargetMC() };
        }
    }

    #[cfg(feature = "target-amdgpu")]
    pub fn initialize_amd_gpu(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeAMDGPUAsmParser, LLVMInitializeAMDGPUAsmPrinter, LLVMInitializeAMDGPUTarget,
            LLVMInitializeAMDGPUTargetInfo, LLVMInitializeAMDGPUTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAMDGPUTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAMDGPUTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAMDGPUAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAMDGPUAsmParser() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeAMDGPUTargetMC() };
        }

        // Disassembler Status Unknown
    }

    #[cfg(feature = "target-systemz")]
    pub fn initialize_system_z(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeSystemZAsmParser, LLVMInitializeSystemZAsmPrinter, LLVMInitializeSystemZDisassembler,
            LLVMInitializeSystemZTarget, LLVMInitializeSystemZTargetInfo, LLVMInitializeSystemZTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSystemZTargetMC() };
        }
    }

    #[cfg(feature = "target-hexagon")]
    pub fn initialize_hexagon(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeHexagonAsmPrinter, LLVMInitializeHexagonDisassembler, LLVMInitializeHexagonTarget,
            LLVMInitializeHexagonTargetInfo, LLVMInitializeHexagonTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeHexagonTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeHexagonTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeHexagonAsmPrinter() };
        }

        // Asm parser status unknown

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeHexagonDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeHexagonTargetMC() };
        }
    }

    #[cfg(feature = "target-nvptx")]
    pub fn initialize_nvptx(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeNVPTXAsmPrinter, LLVMInitializeNVPTXTarget, LLVMInitializeNVPTXTargetInfo,
            LLVMInitializeNVPTXTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeNVPTXTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeNVPTXTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeNVPTXAsmPrinter() };
        }

        // Asm parser status unknown

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeNVPTXTargetMC() };
        }

        // Disassembler status unknown
    }

    #[cfg(feature = "target-msp430")]
    pub fn initialize_msp430(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeMSP430AsmPrinter, LLVMInitializeMSP430Target, LLVMInitializeMSP430TargetInfo,
            LLVMInitializeMSP430TargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMSP430Target() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMSP430TargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMSP430AsmPrinter() };
        }

        // Asm parser status unknown

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeMSP430TargetMC() };
        }

        // Disassembler status unknown
    }

    #[cfg(feature = "target-xcore")]
    pub fn initialize_x_core(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeXCoreAsmPrinter, LLVMInitializeXCoreDisassembler, LLVMInitializeXCoreTarget,
            LLVMInitializeXCoreTargetInfo, LLVMInitializeXCoreTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeXCoreTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeXCoreTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeXCoreAsmPrinter() };
        }

        // Asm parser status unknown

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeXCoreDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeXCoreTargetMC() };
        }
    }

    #[cfg(feature = "target-powerpc")]
    pub fn initialize_power_pc(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializePowerPCAsmParser, LLVMInitializePowerPCAsmPrinter, LLVMInitializePowerPCDisassembler,
            LLVMInitializePowerPCTarget, LLVMInitializePowerPCTargetInfo, LLVMInitializePowerPCTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializePowerPCTargetMC() };
        }
    }

    #[cfg(feature = "target-sparc")]
    pub fn initialize_sparc(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeSparcAsmParser, LLVMInitializeSparcAsmPrinter, LLVMInitializeSparcDisassembler,
            LLVMInitializeSparcTarget, LLVMInitializeSparcTargetInfo, LLVMInitializeSparcTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeSparcTargetMC() };
        }
    }

    #[cfg(feature = "target-bpf")]
    pub fn initialize_bpf(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeBPFAsmPrinter, LLVMInitializeBPFTarget, LLVMInitializeBPFTargetInfo,
            LLVMInitializeBPFTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeBPFTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeBPFTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeBPFAsmPrinter() };
        }

        // No asm parser

        if config.disassembler {
            use llvm_sys::target::LLVMInitializeBPFDisassembler;

            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeBPFDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeBPFTargetMC() };
        }
    }

    #[cfg(feature = "target-lanai")]
    pub fn initialize_lanai(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeLanaiAsmParser, LLVMInitializeLanaiAsmPrinter, LLVMInitializeLanaiDisassembler,
            LLVMInitializeLanaiTarget, LLVMInitializeLanaiTargetInfo, LLVMInitializeLanaiTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLanaiTargetMC() };
        }
    }

    #[cfg(feature = "target-riscv")]
    pub fn initialize_riscv(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeRISCVAsmParser, LLVMInitializeRISCVAsmPrinter, LLVMInitializeRISCVDisassembler,
            LLVMInitializeRISCVTarget, LLVMInitializeRISCVTargetInfo, LLVMInitializeRISCVTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeRISCVTargetMC() };
        }
    }

    #[cfg(feature = "target-loongarch")]
    #[llvm_versions(16..)]
    pub fn initialize_loongarch(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeLoongArchAsmParser, LLVMInitializeLoongArchAsmPrinter, LLVMInitializeLoongArchDisassembler,
            LLVMInitializeLoongArchTarget, LLVMInitializeLoongArchTargetInfo, LLVMInitializeLoongArchTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeLoongArchTargetMC() };
        }
    }

    #[cfg(feature = "target-webassembly")]
    pub fn initialize_webassembly(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVMInitializeWebAssemblyAsmParser, LLVMInitializeWebAssemblyAsmPrinter,
            LLVMInitializeWebAssemblyDisassembler, LLVMInitializeWebAssemblyTarget,
            LLVMInitializeWebAssemblyTargetInfo, LLVMInitializeWebAssemblyTargetMC,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyTarget() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyTargetInfo() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyAsmPrinter() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyAsmParser() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyDisassembler() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMInitializeWebAssemblyTargetMC() };
        }
    }

    /// Initializes the native target (the architecture LLVM was built to run on), as configured by
    /// `config`.
    ///
    /// Not available with the `disable-alltargets-init` feature (llvm-sys does not build the
    /// wrappers it needs then); initialize the target directly instead, e.g. with
    /// `Target::initialize_x86`.
    #[cfg(not(feature = "disable-alltargets-init"))]
    pub fn initialize_native(config: &InitializationConfig) -> Result<(), String> {
        use llvm_sys::target::{
            LLVM_InitializeNativeAsmParser, LLVM_InitializeNativeAsmPrinter, LLVM_InitializeNativeDisassembler,
            LLVM_InitializeNativeTarget,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            let code = unsafe { LLVM_InitializeNativeTarget() };

            if code == 1 {
                return Err("Unknown error in initializing native target".into());
            }
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            let code = unsafe { LLVM_InitializeNativeAsmPrinter() };

            if code == 1 {
                return Err("Unknown error in initializing native asm printer".into());
            }
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            let code = unsafe { LLVM_InitializeNativeAsmParser() };

            if code == 1 {
                // REVIEW: Does parser need to go before printer?
                return Err("Unknown error in initializing native asm parser".into());
            }
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            let code = unsafe { LLVM_InitializeNativeDisassembler() };

            if code == 1 {
                return Err("Unknown error in initializing native disassembler".into());
            }
        }

        Ok(())
    }

    /// Initializes every target LLVM was built with, as configured by `config`.
    ///
    /// Not available with the `disable-alltargets-init` feature (llvm-sys does not build the
    /// wrappers it needs then); initialize the targets directly instead, e.g. with
    /// `Target::initialize_x86`.
    #[cfg(not(feature = "disable-alltargets-init"))]
    pub fn initialize_all(config: &InitializationConfig) {
        use llvm_sys::target::{
            LLVM_InitializeAllAsmParsers, LLVM_InitializeAllAsmPrinters, LLVM_InitializeAllDisassemblers,
            LLVM_InitializeAllTargetInfos, LLVM_InitializeAllTargetMCs, LLVM_InitializeAllTargets,
        };

        if config.base {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllTargets() };
        }

        if config.info {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllTargetInfos() };
        }

        if config.asm_parser {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllAsmParsers() };
        }

        if config.asm_printer {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllAsmPrinters() };
        }

        if config.disassembler {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllDisassemblers() };
        }

        if config.machine_code {
            let _guard = TARGET_LOCK.write().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVM_InitializeAllTargetMCs() };
        }
    }

    pub fn create_target_machine(
        &self,
        triple: &TargetTriple,
        cpu: &str,
        features: &str,
        level: OptimizationLevel,
        reloc_mode: RelocMode,
        code_model: CodeModel,
    ) -> Option<TargetMachine> {
        let cpu = to_c_str(cpu);
        let features = to_c_str(features);

        let target_machine = unsafe {
            LLVMCreateTargetMachine(
                self.target.as_ptr(),
                triple.as_ptr(),
                cpu.as_ptr(),
                features.as_ptr(),
                level.into(),
                reloc_mode.into(),
                code_model.into(),
            )
        };

        if target_machine.is_null() {
            return None;
        }

        unsafe { Some(TargetMachine::new(target_machine)) }
    }

    /// Create a target machine from given [TargetMachineOptions].
    ///
    /// # Example
    ///
    /// ```no_run
    /// use inkwell::targets::{InitializationConfig, Target, TargetTriple, TargetMachineOptions};
    /// use inkwell::OptimizationLevel;
    ///
    /// Target::initialize_x86(&InitializationConfig::default());
    ///
    /// let triple = TargetTriple::create("x86_64-pc-linux-gnu");
    /// let target = Target::from_triple(&triple).unwrap();
    /// let options = TargetMachineOptions::default()
    ///     .set_cpu("x86-64")
    ///     .set_features("+avx2")
    ///     .set_abi("sysv")
    ///     .set_level(OptimizationLevel::Aggressive);
    ///
    /// let target_machine = target.create_target_machine_from_options(&triple, options).unwrap();
    ///
    /// assert_eq!(target_machine.get_cpu().to_str(), Ok("x86-64"));
    /// assert_eq!(target_machine.get_feature_string().to_str(), Ok("+avx2"));
    /// ```
    #[llvm_versions(18..)]
    pub fn create_target_machine_from_options(
        &self,
        triple: &TargetTriple,
        options: TargetMachineOptions,
    ) -> Option<TargetMachine> {
        options.into_target_machine(self.target.as_ptr(), triple)
    }

    pub fn get_first() -> Option<Self> {
        let target = {
            let _guard = TARGET_LOCK.read().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMGetFirstTarget() }
        };

        if target.is_null() {
            return None;
        }

        unsafe { Some(Target::new(target)) }
    }

    pub fn get_next(&self) -> Option<Self> {
        let target = unsafe { LLVMGetNextTarget(self.target.as_ptr()) };

        if target.is_null() {
            return None;
        }

        unsafe { Some(Target::new(target)) }
    }

    pub fn get_name(&self) -> &CStr {
        unsafe { CStr::from_ptr(LLVMGetTargetName(self.target.as_ptr())) }
    }

    pub fn get_description(&self) -> &CStr {
        unsafe { CStr::from_ptr(LLVMGetTargetDescription(self.target.as_ptr())) }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        let c_string = to_c_str(name);

        Self::from_name_raw(c_string.as_ptr())
    }

    pub(crate) fn from_name_raw(c_string: *const ::libc::c_char) -> Option<Self> {
        let target = {
            let _guard = TARGET_LOCK.read().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMGetTargetFromName(c_string) }
        };

        if target.is_null() {
            return None;
        }

        unsafe { Some(Target::new(target)) }
    }

    pub fn from_triple(triple: &TargetTriple) -> Result<Self, LLVMString> {
        let mut target = ptr::null_mut();
        let mut err_string: *mut ::libc::c_char = ::core::ptr::null_mut();

        let code = {
            let _guard = TARGET_LOCK.read().unwrap_or_else(|e| e.into_inner());
            unsafe { LLVMGetTargetFromTriple(triple.as_ptr(), &mut target, &mut err_string) }
        };

        if code == 1 {
            unsafe {
                return Err(LLVMString::new(err_string));
            }
        }

        unsafe { Ok(Target::new(target)) }
    }

    pub fn has_jit(&self) -> bool {
        unsafe { LLVMTargetHasJIT(self.target.as_ptr()) == 1 }
    }

    pub fn has_target_machine(&self) -> bool {
        unsafe { LLVMTargetHasTargetMachine(self.target.as_ptr()) == 1 }
    }

    pub fn has_asm_backend(&self) -> bool {
        unsafe { LLVMTargetHasAsmBackend(self.target.as_ptr()) == 1 }
    }
}

/// An owned target machine, as created by [`Target::create_target_machine`] and friends and
/// disposed with this value. [`TargetMachineRef`] is the borrowed counterpart.
#[repr(transparent)]
#[derive(Debug)]
pub struct TargetMachine {
    pub(crate) target_machine: NonNull<LLVMOpaqueTargetMachine>,
}
const _: () = assert_niche::<TargetMachine>();

/// A target machine owned by something else and borrowed from it for `'a`:
/// [`ExecutionEngine::get_target_machine`](crate::execution_engine::ExecutionEngine::get_target_machine)
/// returns MCJIT's own machine (`LLVMGetExecutionEngineTargetMachine`), which lives as long as
/// the engine. It has every method of [`TargetMachine`] except the constructors;
/// [`TargetMachine::as_ref`] borrows an owned machine the same way.
#[derive(Debug, Clone, Copy)]
pub struct TargetMachineRef<'a> {
    target_machine: NonNull<LLVMOpaqueTargetMachine>,
    _marker: std::marker::PhantomData<&'a ()>,
}

impl<'a> TargetMachineRef<'a> {
    /// # Safety
    ///
    /// `target_machine` must be non-null and stay valid for `'a`.
    pub(crate) unsafe fn new(target_machine: LLVMTargetMachineRef) -> TargetMachineRef<'a> {
        TargetMachineRef {
            target_machine: NonNull::new(target_machine).expect("target machine must be non-null"),
            _marker: std::marker::PhantomData,
        }
    }
}

impl TargetMachine {
    pub unsafe fn new(target_machine: LLVMTargetMachineRef) -> Self {
        assert!(!target_machine.is_null());

        TargetMachine {
            target_machine: unsafe { NonNull::new_unchecked(target_machine) },
        }
    }

    /// Gets the default triple for the current system.
    ///
    /// # Example
    ///
    /// ```no_run
    /// use inkwell::targets::TargetMachine;
    ///
    /// let default_triple = TargetMachine::get_default_triple();
    ///
    /// assert_eq!(default_triple.as_str().to_str(), Ok("x86_64-pc-linux-gnu"));
    /// ```
    pub fn get_default_triple() -> TargetTriple {
        let llvm_string = unsafe { LLVMString::new(LLVMGetDefaultTargetTriple()) };

        unsafe { TargetTriple::new(llvm_string) }
    }

    pub fn normalize_triple(triple: &TargetTriple) -> TargetTriple {
        use llvm_sys::target_machine::LLVMNormalizeTargetTriple;

        let normalized = unsafe { LLVMString::new(LLVMNormalizeTargetTriple(triple.as_ptr())) };

        unsafe { TargetTriple::new(normalized) }
    }

    /// Gets a string containing the host CPU's name (triple).
    ///
    /// # Example Output
    ///
    /// `x86_64-pc-linux-gnu`
    pub fn get_host_cpu_name() -> LLVMString {
        use llvm_sys::target_machine::LLVMGetHostCPUName;

        unsafe { LLVMString::new(LLVMGetHostCPUName()) }
    }

    /// Gets a comma separated list of supported features by the host CPU.
    ///
    /// # Example Output
    ///
    /// `+sse2,+cx16,+sahf,-tbm`
    pub fn get_host_cpu_features() -> LLVMString {
        use llvm_sys::target_machine::LLVMGetHostCPUFeatures;

        unsafe { LLVMString::new(LLVMGetHostCPUFeatures()) }
    }

    /// Borrows this target machine.
    pub fn as_ref(&self) -> TargetMachineRef<'_> {
        TargetMachineRef {
            target_machine: self.target_machine,
            _marker: std::marker::PhantomData,
        }
    }
}

impl<'a> From<&'a TargetMachine> for TargetMachineRef<'a> {
    fn from(target_machine: &'a TargetMachine) -> TargetMachineRef<'a> {
        target_machine.as_ref()
    }
}

impl<'a> From<&TargetMachineRef<'a>> for TargetMachineRef<'a> {
    fn from(target_machine: &TargetMachineRef<'a>) -> TargetMachineRef<'a> {
        *target_machine
    }
}

/// The methods shared by the owned [`TargetMachine`] and the borrowed [`TargetMachineRef`].
macro_rules! target_machine_methods {
    ($Self:ty) => {
        impl $Self {
            /// Acquires the underlying raw pointer belonging to this target machine.
            pub fn as_mut_ptr(&self) -> LLVMTargetMachineRef {
                self.target_machine.as_ptr()
            }

            pub fn get_target(&self) -> Target {
                unsafe { Target::new(LLVMGetTargetMachineTarget(self.target_machine.as_ptr())) }
            }

            pub fn get_triple(&self) -> TargetTriple {
                let str = unsafe { LLVMString::new(LLVMGetTargetMachineTriple(self.target_machine.as_ptr())) };

                unsafe { TargetTriple::new(str) }
            }

            pub fn get_cpu(&self) -> LLVMString {
                unsafe { LLVMString::new(LLVMGetTargetMachineCPU(self.target_machine.as_ptr())) }
            }

            /// The target features the machine was created with. `LLVMGetTargetMachineFeatureString`
            /// returns a copy (`strdup`), which this owns, like [`get_cpu`](Self::get_cpu).
            pub fn get_feature_string(&self) -> LLVMString {
                unsafe { LLVMString::new(LLVMGetTargetMachineFeatureString(self.target_machine.as_ptr())) }
            }

            /// The data layout this machine compiles for, computed afresh (`LLVMCreateTargetDataLayout`)
            /// and owned by the caller.
            pub fn get_data_layout(&self) -> DataLayout {
                unsafe { DataLayout::new(LLVMCreateTargetDataLayout(self.target_machine.as_ptr())) }
            }

            pub fn set_asm_verbosity(&self, verbosity: bool) {
                unsafe { LLVMSetTargetMachineAsmVerbosity(self.target_machine.as_ptr(), verbosity as i32) }
            }

            // TODO: Move to PassManager?
            #[allow(deprecated)]
            pub fn add_analysis_passes<T>(&self, pass_manager: &PassManager<T>) {
                unsafe { LLVMAddAnalysisPasses(self.target_machine.as_ptr(), pass_manager.pass_manager) }
            }

            /// Compiles `module` to assembly or object code and returns the output in a `MemoryBuffer`.
            ///
            /// `LLVMTargetMachineEmit` replaces the module's data layout with the machine's
            /// (`TargetMachineC.cpp`).
            ///
            /// # Example
            ///
            /// ```no_run
            /// use inkwell::OptimizationLevel;
            /// use inkwell::context::Context;
            /// use inkwell::targets::{CodeModel, RelocMode, FileType, Target, TargetMachine, TargetTriple, InitializationConfig};
            ///
            /// Target::initialize_x86(&InitializationConfig::default());
            ///
            /// let opt = OptimizationLevel::Default;
            /// let reloc = RelocMode::Default;
            /// let model = CodeModel::Default;
            /// let target = Target::from_name("x86-64").unwrap();
            /// let target_machine = target.create_target_machine(
            ///     &TargetTriple::create("x86_64-pc-linux-gnu"),
            ///     "x86-64",
            ///     "+avx2",
            ///     opt,
            ///     reloc,
            ///     model
            /// )
            /// .unwrap();
            ///
            /// let context = Context::create();
            /// let module = context.create_module("my_module");
            /// let void_type = context.void_type();
            /// let fn_type = void_type.fn_type(&[], false);
            ///
            /// module.add_function("my_fn", fn_type, None);
            ///
            /// let buffer = target_machine.write_to_memory_buffer(&module, FileType::Assembly).unwrap();
            /// ```
            pub fn write_to_memory_buffer(
                &self,
                module: &Module,
                file_type: FileType,
            ) -> Result<MemoryBuffer<'static>, LLVMString> {
                let mut memory_buffer = ptr::null_mut();
                let mut err_string: *mut ::libc::c_char = ::core::ptr::null_mut();
                let return_code = unsafe {
                    let module_ptr = module.as_mut_ptr();
                    let file_type_ptr = file_type.as_llvm_file_type();

                    LLVMTargetMachineEmitToMemoryBuffer(
                        self.target_machine.as_ptr(),
                        module_ptr,
                        file_type_ptr,
                        &mut err_string,
                        &mut memory_buffer,
                    )
                };

                if return_code == 1 {
                    unsafe {
                        return Err(LLVMString::new(err_string));
                    }
                }

                unsafe { Ok(MemoryBuffer::new(memory_buffer)) }
            }

            /// Compiles `module` to assembly or object code and writes the output to `path`.
            ///
            /// `LLVMTargetMachineEmit` replaces the module's data layout with the machine's
            /// (`TargetMachineC.cpp`).
            ///
            /// # Example
            ///
            /// ```no_run
            /// use inkwell::OptimizationLevel;
            /// use inkwell::context::Context;
            /// use inkwell::targets::{CodeModel, RelocMode, FileType, Target, TargetMachine, TargetTriple, InitializationConfig};
            ///
            /// use std::path::Path;
            ///
            /// Target::initialize_x86(&InitializationConfig::default());
            ///
            /// let opt = OptimizationLevel::Default;
            /// let reloc = RelocMode::Default;
            /// let model = CodeModel::Default;
            /// let path = Path::new("/tmp/some/path/main.asm");
            /// let target = Target::from_name("x86-64").unwrap();
            /// let target_machine = target.create_target_machine(
            ///     &TargetTriple::create("x86_64-pc-linux-gnu"),
            ///     "x86-64",
            ///     "+avx2",
            ///     opt,
            ///     reloc,
            ///     model
            /// )
            /// .unwrap();
            ///
            /// let context = Context::create();
            /// let module = context.create_module("my_module");
            /// let void_type = context.void_type();
            /// let fn_type = void_type.fn_type(&[], false);
            ///
            /// module.add_function("my_fn", fn_type, None);
            ///
            /// assert!(target_machine.write_to_file(&module, FileType::Object, &path).is_ok());
            /// ```
            pub fn write_to_file(&self, module: &Module, file_type: FileType, path: &Path) -> Result<(), LLVMString> {
                let path = path.to_str().expect("Did not find a valid Unicode path string");
                let path_c_string = to_c_str(path);
                let mut err_string: *mut ::libc::c_char = ::core::ptr::null_mut();
                let return_code = unsafe {
                    // REVIEW: Why does LLVM need a mutable ptr to path...?
                    let module_ptr = module.as_mut_ptr();
                    let path_ptr = path_c_string.as_ptr() as *mut _;
                    let file_type_ptr = file_type.as_llvm_file_type();

                    LLVMTargetMachineEmitToFile(
                        self.target_machine.as_ptr(),
                        module_ptr,
                        path_ptr,
                        file_type_ptr,
                        &mut err_string,
                    )
                };

                if return_code == 1 {
                    unsafe {
                        return Err(LLVMString::new(err_string));
                    }
                }

                Ok(())
            }
        }
    };
}

target_machine_methods!(TargetMachine);
target_machine_methods!(TargetMachineRef<'_>);

impl Drop for TargetMachine {
    fn drop(&mut self) {
        unsafe { LLVMDisposeTargetMachine(self.target_machine.as_ptr()) }
    }
}

/// LLVM target machine options provide another way to create target machines,
/// used with [Target::create_target_machine_from_options].
///
/// The option structure exposes an additional setting (i.e., the target ABI)
/// and provides default values for unspecified settings.
#[llvm_versions(18..)]
#[derive(Debug)]
pub struct TargetMachineOptions(NonNull<LLVMOpaqueTargetMachineOptions>);

#[llvm_versions(18..)]
impl Default for TargetMachineOptions {
    fn default() -> Self {
        Self::new()
    }
}

#[llvm_versions(18..)]
impl TargetMachineOptions {
    pub fn new() -> Self {
        let options = unsafe { LLVMCreateTargetMachineOptions() };

        TargetMachineOptions(NonNull::new(options).expect("target machine options must be non-null"))
    }

    pub fn set_cpu(mut self, cpu: &str) -> Self {
        let cpu = to_c_str(cpu);
        unsafe { LLVMTargetMachineOptionsSetCPU(self.inner(), cpu.as_ptr()) };

        self
    }

    pub fn set_features(mut self, features: &str) -> Self {
        let features = to_c_str(features);
        unsafe { LLVMTargetMachineOptionsSetFeatures(self.inner(), features.as_ptr()) };

        self
    }

    pub fn set_abi(mut self, abi: &str) -> Self {
        let abi = to_c_str(abi);
        unsafe { LLVMTargetMachineOptionsSetABI(self.inner(), abi.as_ptr()) };

        self
    }

    pub fn set_level(mut self, level: OptimizationLevel) -> Self {
        unsafe { LLVMTargetMachineOptionsSetCodeGenOptLevel(self.inner(), level.into()) };

        self
    }

    pub fn set_reloc_mode(mut self, reloc_mode: RelocMode) -> Self {
        unsafe { LLVMTargetMachineOptionsSetRelocMode(self.inner(), reloc_mode.into()) }

        self
    }

    pub fn set_code_model(mut self, code_model: CodeModel) -> Self {
        unsafe { LLVMTargetMachineOptionsSetCodeModel(self.inner(), code_model.into()) };

        self
    }

    fn into_target_machine(mut self, target: LLVMTargetRef, triple: &TargetTriple) -> Option<TargetMachine> {
        let target_machine = unsafe { LLVMCreateTargetMachineWithOptions(target, triple.as_ptr(), self.inner()) };

        if target_machine.is_null() {
            return None;
        }

        unsafe { Some(TargetMachine::new(target_machine)) }
    }

    /// SAFETY:
    /// - The internal `LLVMCreateTargetMachineOptionsRef` structure leaks memory
    /// if not disposed via `fn LLVMCreateTargetMachineWithOptions()`.
    /// - The only way to access it is via this private method.
    /// - Disposal is taken care of automatically in `Drop::drop`.
    unsafe fn inner(&mut self) -> LLVMTargetMachineOptionsRef {
        self.0.as_ptr()
    }
}

#[llvm_versions(18..)]
impl Drop for TargetMachineOptions {
    fn drop(&mut self) {
        unsafe { LLVMDisposeTargetMachineOptions(self.0.as_ptr()) };
    }
}
