//! 截取指定标题的窗口，用于人工/自动验收 GUI 渲染。
//!
//! ```bash
//! cargo run -p jojo-tools --example capture_window -- jojo out.png
//! ```
//!
//! 只截目标窗口（不是整屏），避免拍到其它内容。

#[cfg(windows)]
fn main() {
    let mut args = std::env::args().skip(1);
    let title = args.next().unwrap_or_else(|| "jojo".into());
    let out = args.next().unwrap_or_else(|| "window.png".into());

    let windows = xcap::Window::all().expect("枚举窗口失败");
    let target = windows
        .into_iter()
        .find(|w| w.title().map(|t| t.contains(&title)).unwrap_or(false))
        .unwrap_or_else(|| panic!("没找到标题含「{title}」的窗口"));

    let image = target.capture_image().expect("截取窗口失败");
    let (w, h) = (image.width(), image.height());
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .expect("编码 PNG 失败");
    std::fs::write(&out, cursor.into_inner()).expect("写文件失败");
    println!(
        "已截取窗口「{}」 {}x{} → {out}",
        target.title().unwrap_or_default(),
        w,
        h
    );
}

#[cfg(not(windows))]
fn main() {
    eprintln!("该示例仅支持 Windows（xcap 窗口截图）");
}
