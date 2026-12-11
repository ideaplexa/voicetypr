//! Harness binary with the product crate as the own arm.

mod product;

fn main() -> std::process::ExitCode {
    speech_bench::cli::main(product::own)
}
