// Which file is the picture and whether it will do. Shared by the build script and the tests.

/// The smallest width and height a PNG may have.
pub const SMALLEST: u32 = 512;

/// The name of the one picture there is in `assets`.
pub fn choose(svg: bool, png: bool) -> Result<&'static str, String> {
    match (svg, png) {
        (true, false) => Ok("icon.svg"),
        (false, true) => Ok("icon.png"),
        (true, true) => Err("There are two app pictures, assets/icon.svg and assets/icon.png. \
                             Delete the one you do not want and build again."
            .to_owned()),
        (false, false) => Err("The app picture is missing. Put a file named icon.svg or icon.png \
                               into the folder assets and build again."
            .to_owned()),
    }
}

/// Whether `bytes` are a PNG that is square and large enough.
pub fn check_png(bytes: &[u8]) -> Result<(), String> {
    // The signature, then the header: its length, its name, the width and the height.
    let number = |at: usize| {
        let four = bytes.get(at..at + 4)?;
        Some(u32::from_be_bytes(four.try_into().ok()?))
    };
    let side = (bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.get(12..16) == Some(b"IHDR"))
        .then(|| number(16).zip(number(20)))
        .flatten();
    let Some((width, height)) = side else {
        return Err("assets/icon.png is not a PNG picture. Save it as PNG and build again.".into());
    };
    if width == height && width >= SMALLEST {
        return Ok(());
    }
    Err(format!(
        "The app picture assets/icon.png is {width} x {height} pixels. It has to be square and at \
         least {SMALLEST} x {SMALLEST}. Save such a picture under the same name and build again."
    ))
}
