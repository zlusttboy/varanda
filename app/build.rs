use std::path::PathBuf;

/// Uma parte de um arquivo de recursos do Windows.
fn part(kind: u16, id: u16, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    [0xffff, kind, 0xffff, id].iter().for_each(|word: &u16| out.extend(word.to_le_bytes()));
    // Sem versão; idioma neutro.
    out.extend([0; 16]);
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
    out
}

/// O ícone do programa no Explorador e na barra de tarefas, sem depender de mais uma biblioteca.
fn icon(ico: &[u8]) -> Vec<u8> {
    let number = |at: usize| u32::from_le_bytes(ico[at..at + 4].try_into().unwrap()) as usize;
    let count = usize::from(ico[4]);
    let mut out = part(0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for index in 0..count {
        let entry = 6 + index * 16;
        let (size, start) = (number(entry + 8), number(entry + 12));
        out.extend(part(3, index as u16 + 1, &ico[start..start + size]));
        group.extend(&ico[entry..entry + 12]);
        group.extend((index as u16 + 1).to_le_bytes());
    }
    out.extend(part(14, 1, &group));
    out
}

fn main() {
    // Endereço do servidor, definido na compilação do programa que vai para os amigos.
    println!("cargo:rerun-if-env-changed=VARANDA_URL");
    // Número da compilação, para saber se há outra mais nova.
    println!("cargo:rerun-if-env-changed=MESINHA_BUILD");
    let build = std::env::var("MESINHA_BUILD").unwrap_or_else(|_| "de teste".into());
    println!("cargo:rustc-env=MESINHA_LABEL=Compilação {build}");
    println!("cargo:rerun-if-changed=ui/icone.ico");
    let file = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("icone.res");
    std::fs::write(&file, icon(&std::fs::read("ui/icone.ico").unwrap())).unwrap();
    println!("cargo:rustc-link-arg-bins={}", file.display());
    slint_build::compile("ui/app.slint").expect("as telas não compilaram");
}
