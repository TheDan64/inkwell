//! Having a main.rs in a directory w/ mods will force tests to be built in a single binary

#[macro_use]
extern crate inkwell_internals;

mod test_attributes;
mod test_basic_block;
mod test_builder;
mod test_context;
mod test_debug_info;
mod test_execution_engine;
mod test_instruction_conversion;
mod test_instruction_values;
mod test_intrinsics;
mod test_memory_buffer;
mod test_module;
mod test_object_file;
#[cfg(feature = "orc2")]
mod test_orc2;
#[cfg(not(any(
    feature = "llvm17-0",
    feature = "llvm18-1",
    feature = "llvm19-1",
    feature = "llvm20-1",
    feature = "llvm21-1",
    feature = "llvm22-1",
    feature = "llvm23-1"
)))]
mod test_passes;
mod test_passes_on_function;
mod test_targets;
mod test_tari_example;
mod test_types;
mod test_values;
