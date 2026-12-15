use gtk::glib;
use hype_desktop::{
    Result, caffeine, clipboard, controls, err, helpers, media, network, session, temperature,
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
        "prepare-sleep" if rest == ["--watch"] => session::watch_sleep().await,
        "media" => media::run(rest).await,
        "stealth-indicator" if rest.is_empty() => helpers::stealth_indicator().await,
        "--check" => Ok(()),
        _ => Err(err(
            "Usage: hype-status temperature|hotspot|clipboard watch|prepare-sleep --watch|auto-power-profile|caffeine|power-profile|volume|mic|brightness|media|stealth-indicator",
        )),
    }
}

fn main() {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| err("Invalid command argument"))
        })
        .collect::<Result<Vec<_>>>();
    if let Err(error) = args.and_then(|args| glib::MainContext::default().block_on(run(&args))) {
        eprintln!("hype-status: {error}");
        std::process::exit(1);
    }
}
