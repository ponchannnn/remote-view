use remote_view_protocol::PROTOCOL_VERSION;

fn main() {
    println!(
        "remote-view sender {} (protocol v{PROTOCOL_VERSION})",
        env!("CARGO_PKG_VERSION")
    );
}
