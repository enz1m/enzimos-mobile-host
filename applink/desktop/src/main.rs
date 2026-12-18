//! App Link for the enzimOS desktop: your phone's Android apps in windows on this PC.
//!
//! `enzim-applink` opens the picker (pairing, the phone's apps); every app opens in its own window,
//! a process of its own: `enzim-applink --open <package/activity> [--label <name>]`.

mod devshot;
mod link;
mod picker;
mod video;
mod window;

pub const APP_ID: &str = "dev.enzim.AppLink";

fn main() -> iced::Result {
    let args: Vec<String> = std::env::args().collect();
    let arg = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    match arg("--open") {
        Some(component) => {
            let label = arg("--label").unwrap_or_else(|| component.clone());
            window::run(component, label)
        }
        None => picker::run(),
    }
}
