use remote_view_sender::protocol::PROTOCOL_VERSION;

fn main() {
    println!(
        "remote-view sender {} (protocol v{PROTOCOL_VERSION})",
        env!("CARGO_PKG_VERSION")
    );
}
