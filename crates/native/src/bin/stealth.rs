fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    if let Err(error) =
        gtk::glib::MainContext::default().block_on(hype_desktop::stealth::run(&args))
    {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
