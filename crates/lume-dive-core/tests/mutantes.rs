//! BANCADA, nunca vai para a main: roda `mutantes.py` na máquina da fila.
fn roda(args: &[&str]) {
    let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fim = std::process::Command::new("python3").arg("mutantes.py").args(args).current_dir(raiz).status().unwrap();
    assert!(fim.success(), "um mutante sobreviveu, não compilou ou estourou o tempo, ou um teste caiu sem defeito: veja acima");
}
#[test]
#[ignore]
fn lote_a() { roda(&["--lote", "0", "25"]) }
#[test]
#[ignore]
fn lote_b() { roda(&["--lote", "25", "57", "--mais", "9", "21"]) }
#[test]
#[ignore]
fn causa() { roda(&["--lote", "0", "0", "--causa"]) }
#[test]
#[ignore]
fn voltas() { roda(&["--voltas"]) }
