//! Harness binary with the product crate as the own arm.

mod product;

fn main() -> std::process::ExitCode {
    let code = speech_bench::cli::main(product::own);
    #[cfg(feature = "trace")]
    product::print_trace();
    code
}
