fn main() {
    // Endereço do servidor, definido na compilação do programa que vai para os amigos.
    println!("cargo:rerun-if-env-changed=VARANDA_URL");
    slint_build::compile("ui/app.slint").expect("as telas não compilaram");
}
