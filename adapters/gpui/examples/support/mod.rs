use gpui::{App, Entity, Render, Window, WindowOptions};
use std::time::Duration;

pub fn application() -> gpui::Application {
    gpui_platform::application()
}

pub fn open_example_window<V: Render + 'static>(
    cx: &mut App,
    options: WindowOptions,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V> + 'static,
    example_name: &'static str,
) {
    let opening = cx.open_window(options, build);
    cx.spawn(async move |cx| {
        if let Err(err) = opening.await {
            eprintln!("{example_name} window could not open: {err}");

            #[cfg(target_os = "linux")]
            if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_none()
            {
                eprintln!(
                    "No GUI session was detected. Run this example from a local X11/Wayland desktop session."
                );
            }

            #[cfg(target_os = "windows")]
            eprintln!(
                "Hint: run this example from a local desktop session, not a headless or remote shell."
            );

            std::process::exit(1);
        }
        cx.update(|cx| cx.activate(true));
    }).detach();
}

#[allow(dead_code)]
pub async fn sleep(duration: Duration) {
    smol::Timer::after(duration).await;
}
