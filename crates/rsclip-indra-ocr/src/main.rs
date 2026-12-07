use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use rsclip_indra_ocr::{IndraOcr, default_model_dir, plain_text};

const HELP: &str = "rsclip-ocr IMAGE [stdout] [-l LANGUAGE] [--model-dir DIR] [--threads N]\n\n\
Native Indra OCR; prints plain text. Accepts Tesseract-style: IMAGE stdout -l eng.";

fn parse(args: Vec<String>) -> Result<(PathBuf, Option<PathBuf>, usize)> {
    let (mut it, mut img, mut dir, mut thr, mut stdout, mut pos) =
        (args.into_iter(), None, None, 4usize, false, false);
    while let Some(arg) = it.next() {
        if !pos && arg.starts_with('-') {
            match arg.as_str() {
                "--" => pos = true,
                "--model-dir" => dir = Some(it.next().context("--model-dir needs a path")?.into()),
                "--threads" => {
                    let s = it.next().context("--threads needs a number")?;
                    thr = s.parse().context("invalid --threads")?;
                    ensure!(thr > 0, "threads must be at least 1");
                }
                "-l" => {
                    it.next().context("-l needs a language")?;
                }
                v => bail!("unknown option: {v}"),
            }
            continue;
        }
        if img.is_none() {
            img = Some(arg.into());
        } else if arg == "stdout" && !stdout {
            stdout = true;
        } else {
            bail!("unexpected argument: {arg}; only stdout output is supported");
        }
    }
    Ok((
        img.context("an image path is required; see --help")?,
        dir,
        thr,
    ))
}

fn main() {
    let res = (|| -> Result<String> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        if args == ["--help"] || args == ["-h"] {
            return Ok(HELP.into());
        }
        if args == ["--version"] {
            return Ok(format!("rsclip-ocr {}", env!("CARGO_PKG_VERSION")));
        }
        let (img, dir, thr) = parse(args)?;
        let mut ocr = IndraOcr::load(dir.map(Ok).unwrap_or_else(default_model_dir)?, thr)?;
        Ok(plain_text(&ocr.recognize_file(img)?))
    })();
    match res {
        Ok(out) => println!("{out}"),
        Err(err) => {
            eprintln!("rsclip-ocr: {err:#}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_invalid_invocations() {
        let o = parse(
            [
                "/tmp/clip.png",
                "stdout",
                "-l",
                "eng",
                "--threads",
                "2",
                "--model-dir",
                "/tmp/models",
            ]
            .map(str::to_string)
            .to_vec(),
        )
        .unwrap();
        assert_eq!(
            o,
            (
                PathBuf::from("/tmp/clip.png"),
                Some(PathBuf::from("/tmp/models")),
                2
            )
        );
        for args in [
            vec![],
            vec!["a.png", "-l"],
            vec!["a.png", "--threads", "0"],
            vec!["a.png", "out.txt"],
        ] {
            assert!(parse(args.into_iter().map(str::to_string).collect()).is_err());
        }
    }
}
