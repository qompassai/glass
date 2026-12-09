// Compiles the Slint UI when the `gui` feature is on; a no-op for the
// core-only cross-compile proofs (Android / Windows / aarch64), which
// build the same library without the widget face.
fn main() {
    #[cfg(feature = "gui")]
    {
        slint_build::compile("ui/main.slint").expect("slint ui compiles");
    }
}
