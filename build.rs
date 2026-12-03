fn main() {
    // The bundled icons, compiled into the binary so a run from the source
    // tree finds them as an installed one does.
    glib_build_tools::compile_resources(&["resources/icons"], "resources/cargo.gresource.xml", "cargo.gresource");
}
