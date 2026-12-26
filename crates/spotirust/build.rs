fn git(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("git").args(args).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// `branch (commit)` for Settings and bug reports. A build without git just says less.
fn build_id() {
    println!("cargo:rerun-if-env-changed=SPOTIRUST_COMMIT");
    println!("cargo:rerun-if-env-changed=GITHUB_REF_TYPE");
    // An unpacked source archive can lie inside someone else's repository.
    let ours = git(&["rev-parse", "--show-prefix"]).as_deref() == Some("crates/spotirust/");
    let git = |args: &[&str]| ours.then(|| git(args)).flatten();
    // HEAD moves with a checkout, its log with every commit. In a worktree git knows where they are.
    for file in ["HEAD", "logs/HEAD"] {
        if let Some(path) = git(&["rev-parse", "--git-path", file]).filter(|p| std::path::Path::new(p).exists()) {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    // Nix builds without a repository and passes the commit.
    let commit = std::env::var("SPOTIRUST_COMMIT").ok().filter(|c| !c.is_empty()).or_else(|| git(&["rev-parse", "HEAD"]));
    let commit = commit.map(|c| format!("({})", c.chars().take(7).collect::<String>()));
    // CI checks a release tag out without a branch. The tag would only repeat the version.
    let release = ours && std::env::var("GITHUB_REF_TYPE").as_deref() == Ok("tag");
    let branch = git(&["symbolic-ref", "--short", "-q", "HEAD"]).or_else(|| release.then(|| "release".into()));
    let id: Vec<String> = branch.into_iter().chain(commit).collect();
    println!("cargo:rustc-env=SPOTIRUST_BUILD={}", id.join(" "));
}

/// Apply a continuous-corner mask to every native icon size. Preserve the
/// hand-tuned small glyphs and the original source icon for future builds.
fn window_icons() -> std::path::PathBuf {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let source = include_bytes!("../../assets/spotirust.ico");
    println!("cargo:rerun-if-changed=../../assets/spotirust.ico");
    let count = u16::from_le_bytes([source[4], source[5]]) as usize;
    let mut ico = source[..6 + count * 16].to_vec();
    for i in 0..count {
        let entry = 6 + 16 * i;
        let field = |at| u32::from_le_bytes(source[at..at + 4].try_into().unwrap()) as usize;
        let start = field(entry + 12);
        let data = &source[start..start + field(entry + 8)];
        let mut reader = png::Decoder::new(std::io::Cursor::new(data)).read_info().unwrap();
        let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        assert_eq!(frame.color_type, png::ColorType::Rgba);
        assert_eq!(frame.bit_depth, png::BitDepth::Eight);
        let size = frame.width as usize;
        assert_eq!(frame.height as usize, size);
        // A superellipse with a diagonal inset close to a 22% corner radius.
        let axis = |n: usize| ((2. * n as f32 + 1.) / size as f32 - 1.).abs();
        for (j, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let (x, y) = (axis(j % size), axis(j / size));
            let distance = (x.powf(4.9) + y.powf(4.9)).powf(1. / 4.9);
            let coverage = (0.5 + (1. - distance) * size as f32 * 0.5).clamp(0., 1.);
            pixel[3] = (pixel[3] as f32 * coverage).round() as u8;
        }
        let mut encoded = Vec::new();
        let mut encoder = png::Encoder::new(&mut encoded, frame.width, frame.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
        if size == 256 {
            std::fs::write(out.join("window.png"), &encoded).unwrap();
        }
        let offset = ico.len() as u32;
        ico[entry + 8..entry + 12].copy_from_slice(&(encoded.len() as u32).to_le_bytes());
        ico[entry + 12..entry + 16].copy_from_slice(&offset.to_le_bytes());
        ico.extend_from_slice(&encoded);
    }
    let path = out.join("Spotirust-rounded.ico");
    std::fs::write(&path, ico).unwrap();
    path
}

fn main() {
    build_id();
    println!("cargo:rerun-if-changed=src/connect/wire.proto");
    protobuf_codegen::Codegen::new()
        .pure()
        .include("src/connect")
        .input("src/connect/wire.proto")
        .cargo_out_dir("connect")
        .run_from_script();
    let icon = window_icons();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_language(0x0409);
    res.set_icon(icon.to_str().expect("icon path"));
    res.set("ProductVersion", env!("CARGO_PKG_VERSION"));
    res.set("ProductName", "SpotiRust");
    res.set("FileDescription", "SpotiRust");
    res.set("OriginalFilename", "Spotirust.exe");
    res.set("InternalName", "Spotirust");
    res.set("CompanyName", "Spotirust");
    res.set("LegalCopyright", "Copyright (c) 2026 Spotirust");
    res.set("Comments", "Spotirust - independent Spotify client");
    res.compile().expect("compile Windows resources");
}
