//! BANCADA, nunca vai para a main: roda `mutantes.py` na máquina da fila, numa vaga só.
#[test]
fn mutantes() {
    let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fim = std::process::Command::new("python3").arg("mutantes.py").current_dir(raiz).status().unwrap();
    assert!(fim.success(), "um mutante sobreviveu, não compilou ou estourou o tempo: veja acima");
}
