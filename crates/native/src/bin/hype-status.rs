use gtk::glib;
use hype_desktop::{
    Result, caffeine, clipboard, controls, err, helpers, media, network, temperature,
};

async fn run(args: &[String]) -> Result<()> {
    let (command, rest) = args
        .split_first()
        .map_or(("", &[][..]), |(command, rest)| (command.as_str(), rest));
    match command {
        "temperature" => temperature::run("temperature", &["watch".into()]).await,
        "hotspot" => network::watch_status().await,
        "clipboard" if rest == ["watch"] => clipboard::watch().await,
        "clipboard" if rest.len() == 2 && rest[0] == "owner" => clipboard::owner(&rest[1]),
        "brightness" | "volume" | "mic" | "power-profile" | "auto-power-profile" => {
            controls::run_headless(command, rest).await
        }
        "caffeine" => caffeine::run(command, rest).await,
        "media" => media::run(rest).await,
        "stealth-indicator" if rest.is_empty() => helpers::stealth_indicator().await,
        "--check" => Ok(()),
        _ => Err(err(
            "Usage: hype-status temperature|hotspot|clipboard watch|auto-power-profile|caffeine|power-profile|volume|mic|brightness|media|stealth-indicator",
        )),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = glib::MainContext::default().block_on(run(&args)) {
        eprintln!("hype-status: {error}");
        std::process::exit(1);
    }
}
