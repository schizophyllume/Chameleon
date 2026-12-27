//! See crates/vault. It's a program of its own so that little else runs with the keys.

fn main() -> std::process::ExitCode {
    chameleon_vault::main()
}
