#[cfg(all(target_os = "linux", feature = "linux-gui"))]
#[path = "../host/server/main.rs"]
mod media;
fn main() {
    #[cfg(all(target_os = "linux", feature = "linux-gui"))]
    if std::env::args_os()
        .next()
        .is_some_and(|arg| std::path::Path::new(&arg).ends_with("desklink-media"))
    {
        if let Err(e) = media::main() {
            eprintln!("DeskLink: {e}");
            std::process::exit(1);
        }
        return;
    }
    std::process::exit(desklink::session::entry())
}
