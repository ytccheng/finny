//! finny: Finny desktop companion binary (mirrors the `kalino` CLI entrypoint without modifying `src/main.rs`).

use kalino::cli::{ended, read, Read};

fn main() {
    std::env::set_var(kalino_voice::onnx::SILENT.0, kalino_voice::onnx::SILENT.1); // before any thread (its doc)
    one_heap();
    kalino::screen::prepare();
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let code = match read(&argv) {
        Read::Ended(e) => ended(e),
        Read::Run(cmd, ns) => kalino::cli::run(&cmd, ns),
    };
    std::process::exit(code);
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn one_heap() {
    extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    const M_ARENA_MAX: i32 = -8;
    unsafe {
        mallopt(M_ARENA_MAX, 1);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn one_heap() {}
