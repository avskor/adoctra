//! Installer check on a real window. Only capture the dedicated fixture,
//! never a restored session or a document passed by the user.
use super::{Event, Workspace};
use iced::{Task, window};

pub const FIXTURE: &str = "package-smoke.adoc";

pub fn requested() -> bool {
    std::env::args_os()
        .skip(1)
        .eq([std::ffi::OsStr::new("--package-smoke-test")])
}

pub fn capture(workspace: &Workspace) -> Task<Event> {
    let tab = workspace.current();
    assert_eq!(
        tab.file.path.as_deref().and_then(|p| p.file_name()),
        Some(std::ffi::OsStr::new(FIXTURE))
    );
    assert_eq!(
        tab.text.as_str(),
        "= Adoctra\n\n== Preview\n\nPackage *smoke test*.\n"
    );
    let output = tab.file.path.as_ref().unwrap().with_file_name("window.png");
    window::oldest().and_then(move |id| capture_frame(id, 20, output.clone()))
}

// A preview message can arrive before Iced presents the new frame. Wait for
// the red headings in both the editor and the preview, even on slow runners.
fn capture_frame(id: window::Id, retries: u8, output: std::path::PathBuf) -> Task<Event> {
    window::screenshot(id).then(move |image| {
        let width = image.size.width as usize;
        let mut headings = [0_usize; 2];
        for (i, &[r, g, b, _]) in image.rgba.as_chunks::<4>().0.iter().enumerate() {
            if r > 140 && r.saturating_sub(g.max(b)) > 60 {
                headings[usize::from(i % width >= width / 2)] += 1;
            }
        }
        let ready = headings.iter().all(|count| *count > 10);
        if !ready && retries > 0 {
            let output = output.clone();
            return Task::future(async_io::Timer::after(std::time::Duration::from_millis(
                250,
            )))
            .then(move |_| capture_frame(id, retries - 1, output.clone()));
        }
        let file = std::fs::File::create_new(&output).expect("create window.png");
        let mut png = png::Encoder::new(file, image.size.width, image.size.height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        let mut writer = png.write_header().expect("PNG header");
        writer.write_image_data(&image.rgba).expect("PNG pixels");
        writer.finish().expect("finish PNG");
        if !ready {
            eprintln!("Missing headings in editor or preview: {headings:?}");
            std::process::exit(1);
        }
        iced::exit()
    })
}
