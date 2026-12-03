//! Bake the built-in TypeScript modules of `modules/` to QuickJS bytecode with the names `kvik:…`.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    kvik_build::build("kvik")
}
