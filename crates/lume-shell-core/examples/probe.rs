//! Prints each service's first state: `cargo run --example probe`.

use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut net = lume_shell_core::net::spawn();
    let mut bt = lume_shell_core::bluetooth::spawn();
    let mut sys = lume_shell_core::system::spawn();
    let mut phones = lume_shell_core::phones::spawn();
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let _ = sys.changed().await;
    println!("net: {:#?}", net.borrow_and_update());
    println!("bluetooth: {:#?}", bt.borrow_and_update());
    println!("system: {:#?}", sys.borrow_and_update());
    let _ = tokio::time::timeout(Duration::from_secs(40), phones.changed()).await;
    println!("phones: {:#?}", phones.borrow_and_update());
}
