//! Native Indra image OCR. Preprocessing and decoding adapted from datalab-to/indra (Apache-2.0).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use image::{
    GrayImage, ImageReader, Luma,
    imageops::{self, FilterType},
};
use ort::{ep::CPU, session::Session, value::Tensor};
use serde::Deserialize;

pub const MODEL_REVISION: &str = "ed345c7f158eddbc7dee0c6a7269afb75a94f7e8";

#[derive(Clone, Debug)]
pub struct Line {
    pub bbox: [f32; 4],
    pub text: String,
    pub confidence: f32,
}

pub struct IndraOcr {
    det: Session,
    rec: Session,
    order: Session,
    orient: Option<Session>,
    cjk: Option<(Session, Session, Vec<String>)>,
    vocab: Vec<String>,
    long_side: u32,
    height: u32,
}
#[derive(Deserialize)]
struct Metadata {
    det_long_side: u32,
    rec_height: u32,
    vocab: String,
    vocab_cjk: Option<String>,
}
#[derive(Deserialize)]
struct VocabJson {
    #[serde(default)]
    blank: usize,
    chars: Vec<String>,
}

macro_rules! fns {
    ($( $vis:vis $f:ident ( $($a:ident : $t:ty),* ) -> $r:ty => $b:expr );* $(;)?) => {
        $( $vis fn $f($($a: $t),*) -> $r { $b } )*
    };
}

fn oe<E: std::fmt::Display>(e: E) -> anyhow::Error {
    anyhow::anyhow!("{e}")
}
fn run_line<'a>(
    s: &'a mut Session,
    h: usize,
    w: usize,
    pw: usize,
    ink: Vec<f32>,
) -> Result<ort::session::SessionOutputs<'a>> {
    Ok(s.run(ort::inputs!["x" => Tensor::from_array(([1, 1, h, pw], ink))?, "widths" => Tensor::from_array(([1], vec![w as i64]))?])?)
}

fns!(
    parse_vocab(json: &str) -> Result<Vec<String>> => { let v: VocabJson = serde_json::from_str(json).context("parsing Indra vocabulary")?; ensure!(v.blank == 0 && !v.chars.is_empty(), "unsupported Indra vocabulary"); Ok(v.chars) };
    pub default_model_dir() -> Result<PathBuf> => { if let Some(p) = std::env::var_os("INDRA_OCR_MODEL_DIR") { return Ok(p.into()); } Ok(directories::BaseDirs::new().context("finding user cache dir")?.cache_dir().join("rsclip/indra").join(MODEL_REVISION)) };
    median(xs: Vec<f32>) -> f32 => { let mut xs = xs; xs.sort_by(f32::total_cmp); (xs[xs.len() / 2] + xs[(xs.len() - 1) / 2]) * 0.5 };
    to_ink_map(img: &GrayImage, pw: usize, ph: usize) -> Vec<f32> => { let mut ink = vec![0.0; pw * ph]; for (x, y, p) in img.enumerate_pixels() { ink[y as usize * pw + x as usize] = 1.0 - p[0] as f32 / 255.0; } ink };
    page_input(gray: &GrayImage, side: u32, square: bool) -> (Vec<f32>, usize, usize) => {
        let sc = side as f64 / gray.width().max(gray.height()) as f64;
        let (w, h) = (((gray.width() as f64 * sc).round_ties_even() as u32).max(1), ((gray.height() as f64 * sc).round_ties_even() as u32).max(1));
        let (pw, ph) = if square { (side, side) } else { (w.div_ceil(32) * 32, h.div_ceil(32) * 32) };
        (to_ink_map(&imageops::resize(gray, w, h, FilterType::Triangle), pw as usize, ph as usize), pw as usize, ph as usize)
    };
    read_image(path: &Path) -> Result<GrayImage> => {
        let mut r = ImageReader::open(path)?.with_guessed_format()?;
        let mut lim = image::Limits::default();
        (lim.max_image_width, lim.max_image_height) = (Some(16_384), Some(16_384));
        r.limits(lim);
        let dec = r.into_decoder()?;
        let (w, h) = image::ImageDecoder::dimensions(&dec);
        ensure!(u64::from(w) * u64::from(h) <= 100_000_000, "image exceeds 100 megapixels");
        let rgba = image::DynamicImage::from_decoder(dec).with_context(|| format!("decoding {}", path.display()))?.into_rgba8();
        Ok(GrayImage::from_fn(rgba.width(), rgba.height(), |x, y| { let [r, g, b, a] = rgba.get_pixel(x, y).0.map(u32::from); Luma([((((299 * r + 587 * g + 114 * b + 500) / 1000) * a + 255 * (255 - a) + 127) / 255) as u8]) }))
    };
    pub plain_text(lines: &[Line]) -> String => lines.iter().map(|l| l.text.trim()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
    pub remove_duplicate_fragments(lines: &mut Vec<Line>) -> () => {
        let keep: Vec<_> = lines.iter().enumerate().map(|(i, l)| {
            let ([x0, y0, x1, y1], area) = (l.bbox, (l.bbox[2] - l.bbox[0]) * (l.bbox[3] - l.bbox[1]));
            !lines.iter().enumerate().any(|(j, o)| {
                if i == j || l.text.is_empty() || o.text.len() <= l.text.len() || !o.text.contains(&l.text) { return false; }
                let [a0, b0, a1, b1] = o.bbox;
                (x1.min(a1) - x0.max(a0)).max(0.0) * (y1.min(b1) - y0.max(b0)).max(0.0) > area * 0.75
            })
        }).collect();
        let mut idx = 0;
        lines.retain(|_| { idx += 1; keep[idx - 1] });
    };
    pub decode_boxes(data: &[f32], w: usize, h: usize) -> Vec<[f32; 4]> => {
        let Some(area) = w.checked_mul(h).filter(|&a| a > 0 && data.len() >= a.saturating_mul(3)) else { return Vec::new(); };
        let (mut seen, mut stack, mut boxes) = (vec![false; area], Vec::new(), Vec::new());
        for st in 0..area {
            if seen[st] || !(data[st] > 0.0 && data[st].is_finite()) { continue; }
            seen[st] = true; stack.push(st);
            let (mut l, mut r, mut top, mut bot, mut n) = (w, 0, 0.0f32, 0.0f32, 0usize);
            while let Some(i) = stack.pop() {
                let (x, y) = (i % w, i / w);
                (l, r, n) = (l.min(x), r.max(x + 1), n + 1);
                let cy = (y as f32 + 0.5) * 2.0;
                (top, bot) = (top + cy - data[area + i], bot + cy + data[2 * area + i]);
                for nb in [(x > 0).then(|| i - 1), (x + 1 < w).then_some(i + 1), (y > 0).then(|| i - w), (y + 1 < h).then_some(i + w)].into_iter().flatten() {
                    if !seen[nb] && data[nb] > 0.0 && data[nb].is_finite() { seen[nb] = true; stack.push(nb); }
                }
            }
            if n >= 2 {
                let (y0, y1) = (top / n as f32, bot / n as f32);
                let ex = 0.15 * (y1 - y0).max(1.0);
                boxes.push([l as f32 * 2.0 - ex, y0, r as f32 * 2.0 + ex, y1]);
            }
        }
        boxes
    };
    pub crop_line(gray: &GrayImage, bbox: [f32; 4], height: u32) -> (Vec<f32>, usize, usize) => {
        let (gw, gh) = (gray.width() as f64, gray.height() as f64);
        let [x0, y0, x1, y1] = bbox.map(|v| if v.is_finite() { f64::from(v) } else { 0.0 });
        let (x0, x1, y0, y1) = (x0.clamp(0.0, gw), x1.clamp(0.0, gw), y0.clamp(0.0, gh), y1.clamp(0.0, gh));
        let lh = (y1 - y0).max(1.0);
        let (l, t, r, b) = ((x0 - 0.3 * lh).floor() as i64, (y0 - 0.2 * lh).floor() as i64, (x1 + 0.3 * lh).ceil() as i64, (y1 + 0.2 * lh).ceil() as i64);
        let (w, h) = (r.saturating_sub(l).clamp(1, 32_768) as u32, b.saturating_sub(t).clamp(1, 32_768) as u32);
        let crop = GrayImage::from_fn(w, h, |x, y| {
            let (sx, sy) = (i64::from(x) + l, i64::from(y) + t);
            if sx >= 0 && sy >= 0 && sx < i64::from(gray.width()) && sy < i64::from(gray.height()) { *gray.get_pixel(sx as u32, sy as u32) } else { Luma([255]) }
        });
        let width = ((f64::from(w) * f64::from(height) / f64::from(h)).round_ties_even() as u32).clamp(8, 4096);
        let padded = width.div_ceil(8) as usize * 8;
        (to_ink_map(&imageops::resize(&crop, width, height, FilterType::Triangle), padded, height as usize), width as usize, padded)
    };
    decode_ctc(ids: &[i64], probs: &[f32], vocab: &[String]) -> Result<(String, f32)> => {
        let (mut toks, mut prev, mut conf) = (Vec::new(), 0i64, 0.0f32);
        for (&id, &p) in ids.iter().zip(probs) {
            if id != 0 && id != prev { ensure!(id > 0 && id as usize <= vocab.len(), "token outside vocabulary: {id}"); toks.push(&vocab[id as usize - 1]); conf += p; }
            prev = id;
        }
        conf /= toks.len().max(1) as f32;
        let mut text = String::new();
        if conf >= 0.5 {
            for (i, tok) in toks.iter().enumerate() {
                text.push_str(tok);
                let na = toks.get(i + 1).and_then(|s| s.chars().next()).is_some_and(char::is_alphabetic);
                if tok.len() > 2 && tok.starts_with('\\') && tok[1..].chars().all(char::is_alphabetic) && na { text.push(' '); }
            }
        }
        Ok((text.trim().into(), conf))
    };
    line_features(lines: &[Line], width: f32, height: f32) -> Vec<f32> => {
        let med = median(lines.iter().map(|l| (l.bbox[3] - l.bbox[1]).max(1e-3)).collect());
        let mut out = Vec::with_capacity(lines.len() * 16);
        for line in lines {
            let [x0, y0, x1, y1] = line.bbox;
            let (w, h) = ((x1 - x0).max(1e-3), (y1 - y0).max(1e-3));
            out.extend([x0 / width, y0 / height, x1 / width, y1 / height, (x0 + x1) / (2.0 * width), (y0 + y1) / (2.0 * height), w / width, (h / med).ln(), (w / h).ln() / 4.0, med / height * 20.0]);
            let cs: Vec<_> = line.text.trim().chars().collect();
            if cs.is_empty() { out.extend([0.0; 6]); continue; }
            let (first, last) = (cs[0], *cs.last().unwrap());
            let pref: String = cs.iter().take(3).collect();
            let num = pref.trim_end_matches(['.', ')']);
            let list = "•-–▪◦*·→".contains(first) || (cs.len() > 3 && !num.is_empty() && num.chars().all(char::is_numeric));
            let dig = cs.iter().filter(|c| c.is_numeric()).count() as f32 / cs.len() as f32;
            let b = |v: bool| u8::from(v) as f32;
            out.extend([(cs.len() as f32).ln_1p() / 5.0, dig, b(list), b(last == '-'), b(".!?:;".contains(last)), b(first.is_uppercase())]);
        }
        out
    };
    pub decode_order(logits: &[f32], n: usize) -> Vec<usize> => {
        if n == 0 || logits.len() < n.saturating_mul(n) { return (0..n).collect(); }
        let lp: Vec<f32> = logits.iter().map(|&x| x.min(0.0) - (-x.abs()).exp().ln_1p()).collect();
        let sc: Vec<f32> = (0..n).map(|i| (0..n).map(|j| lp[j * n + i] - lp[i * n + j]).sum()).collect();
        let mut order: Vec<_> = (0..n).collect();
        order.sort_by(|&a, &b| sc[a].total_cmp(&sc[b]));
        for _ in 0..4 {
            let mut improved = false;
            for x in order.clone() {
                let cur = order.iter().position(|&i| i == x).unwrap();
                let rest: Vec<_> = order.iter().copied().filter(|&i| i != x).collect();
                let mut g: f32 = rest.iter().map(|&i| lp[x * n + i]).sum();
                let mut gs = vec![g];
                for &i in &rest { g += lp[i * n + x] - lp[x * n + i]; gs.push(g); }
                let best = (0..n).max_by(|&a, &b| gs[a].total_cmp(&gs[b])).unwrap();
                if gs[best] > gs[cur] + 1e-6 { order = rest; order.insert(best, x); improved = true; }
            }
            if !improved { break; }
        }
        order
    };
);

impl IndraOcr {
    pub fn load(model_dir: impl AsRef<Path>, threads: usize) -> Result<Self> {
        ensure!(threads > 0, "threads must be at least 1");
        let dir = model_dir.as_ref();
        let mp = dir.join("meta.json");
        let meta: Metadata = serde_json::from_slice(
            &std::fs::read(&mp).with_context(|| format!("reading {}", mp.display()))?,
        )?;
        ensure!(
            (32..=2048).contains(&meta.det_long_side) && meta.rec_height == 32,
            "unsupported Indra metadata"
        );
        let env = ort::init()
            .with_name("rsclip-indra")
            .with_telemetry(false)
            .build()?;
        let load = |name: &str| -> Result<Session> {
            let p = dir.join(name);
            let b = Session::builder(&env)?
                .with_intra_threads(threads)
                .map_err(oe)?
                .with_inter_threads(1)
                .map_err(oe)?
                .with_memory_pattern(false)
                .map_err(oe)?;
            b.with_execution_providers([CPU::default().with_arena_allocator(false).build()])
                .map_err(oe)?
                .commit_from_file(&p)
                .with_context(|| format!("loading {}", p.display()))
        };
        let has = |n| dir.join(n).is_file();
        let cjk = match (has("script.onnx"), has("rec_cjk.onnx")) {
            (false, false) => None,
            (true, true) => Some((
                load("script.onnx")?,
                load("rec_cjk.onnx")?,
                parse_vocab(
                    meta.vocab_cjk
                        .as_deref()
                        .context("missing CJK vocabulary")?,
                )?,
            )),
            _ => bail!("Chinese OCR requires both script.onnx and rec_cjk.onnx"),
        };
        let orient = has("orient.onnx")
            .then(|| load("orient.onnx"))
            .transpose()?;
        Ok(Self {
            det: load("det.onnx")?,
            rec: load("rec.onnx")?,
            order: load("order.onnx")?,
            orient,
            cjk,
            vocab: parse_vocab(&meta.vocab)?,
            long_side: meta.det_long_side,
            height: meta.rec_height,
        })
    }

    pub fn recognize_file(&mut self, path: impl AsRef<Path>) -> Result<Vec<Line>> {
        self.recognize(&read_image(path.as_ref())?)
    }

    pub fn recognize(&mut self, gray: &GrayImage) -> Result<Vec<Line>> {
        let (gw, gh) = gray.dimensions();
        ensure!(gw > 0 && gh > 0, "empty image");
        ensure!(
            u64::from(gw) * u64::from(gh) <= 100_000_000,
            "image exceeds 100 megapixels"
        );
        let gray = if let Some(s) = &mut self.orient {
            let out = s.run(ort::inputs!["x" => Tensor::from_array(([1, 1, 768, 768], page_input(gray, 768, true).0))?])?;
            let (_, p) = out[0].try_extract_tensor::<f32>()?;
            ensure!(p.len() == 4, "unexpected orientation output");
            let turn = (0..4).max_by(|&a, &b| p[a].total_cmp(&p[b])).unwrap();
            match (p[turn] > 0.95, turn) {
                (true, 1) => imageops::rotate90(gray),
                (true, 2) => imageops::rotate180(gray),
                (true, 3) => imageops::rotate270(gray),
                _ => gray.clone(),
            }
        } else {
            gray.clone()
        };
        let boxes = self.detect(&gray)?;
        ensure!(
            boxes.len() <= 2048,
            "image has too many text lines (maximum 2048)"
        );
        let mut lines = self.read_lines(&gray, &boxes)?;
        remove_duplicate_fragments(&mut lines);
        let n = lines.len();
        if n >= 2 {
            let (w, h) = gray.dimensions();
            let feats =
                Tensor::from_array(([1, n, 16], line_features(&lines, w as f32, h as f32)))?;
            let out = self.order.run(ort::inputs!["feats" => feats, "mask" => Tensor::from_array(([1, n], vec![true; n]))?])?;
            let (_, logits) = out[0].try_extract_tensor::<f32>()?;
            ensure!(
                logits.len() == n * n && logits.iter().all(|x| x.is_finite()),
                "unexpected reading order output"
            );
            let mut orig: Vec<_> = std::mem::take(&mut lines).into_iter().map(Some).collect();
            lines = decode_order(logits, n)
                .into_iter()
                .map(|i| orig[i].take().unwrap())
                .collect();
        }
        Ok(lines)
    }

    fn detect(&mut self, gray: &GrayImage) -> Result<Vec<[f32; 4]>> {
        let mut run = |side: u32| -> Result<(Vec<[f32; 4]>, f32)> {
            let (ink, w, h) = page_input(gray, side, false);
            let out = self
                .det
                .run(ort::inputs!["x" => Tensor::from_array(([1, 1, h, w], ink))?])?;
            let (sh, data) = out[0].try_extract_tensor::<f32>()?;
            ensure!(
                sh.len() == 4 && sh[0] == 1 && sh[1] == 3,
                "unexpected detector output"
            );
            let (oh, ow) = (usize::try_from(sh[2])?, usize::try_from(sh[3])?);
            ensure!(
                data.len() >= 3usize.saturating_mul(ow).saturating_mul(oh),
                "truncated detector output"
            );
            Ok((
                decode_boxes(data, ow, oh),
                side as f32 / gray.width().max(gray.height()) as f32,
            ))
        };
        let (mut boxes, mut sc) = run(self.long_side)?;
        if boxes.len() >= 8 {
            let med = median(boxes.iter().map(|b| b[3] - b[1]).collect());
            let side = ((self.long_side as f32 * 12.0 / med.max(1.0)).min(2048.0) as u32 / 32) * 32;
            if med < 9.0 && side > self.long_side {
                (boxes, sc) = run(side)?;
            }
        }
        let (gw, gh) = (gray.width() as f32, gray.height() as f32);
        for b in &mut boxes {
            *b = [
                (b[0] / sc).clamp(0.0, gw),
                (b[1] / sc).clamp(0.0, gh),
                (b[2] / sc).clamp(0.0, gw),
                (b[3] / sc).clamp(0.0, gh),
            ];
        }
        boxes.retain(|b| b.iter().all(|n| n.is_finite()) && b[2] > b[0] && b[3] > b[1]);
        Ok(boxes)
    }

    fn read_lines(&mut self, gray: &GrayImage, boxes: &[[f32; 4]]) -> Result<Vec<Line>> {
        let (mut lines, h) = (Vec::with_capacity(boxes.len()), self.height as usize);
        for &bbox in boxes {
            let (ink, w, pw) = crop_line(gray, bbox, self.height);
            let (mut rec, mut vocab) = (&mut self.rec, &self.vocab);
            if let Some((script, cjk, cjk_v)) = &mut self.cjk {
                let out = run_line(script, h, w, pw, ink.clone())?;
                let (_, p) = out[0].try_extract_tensor::<f32>()?;
                ensure!(p.len() == 1, "unexpected script classifier output");
                if p[0] > 0.5 {
                    (rec, vocab) = (cjk, cjk_v);
                }
            }
            let out = run_line(rec, h, w, pw, ink)?;
            let ((_, best), (_, pmax), (_, lens)) = (
                out[0].try_extract_tensor::<i64>()?,
                out[1].try_extract_tensor::<f32>()?,
                out[2].try_extract_tensor::<i64>()?,
            );
            ensure!(lens.len() == 1, "unexpected recognizer length output");
            let len = usize::try_from(lens[0])?;
            ensure!(
                len <= best.len() && len <= pmax.len(),
                "bad sequence length"
            );
            let (text, confidence) = decode_ctc(&best[..len], &pmax[..len], vocab)?;
            lines.push(Line {
                bbox,
                text,
                confidence,
            });
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_oversized_image_and_handles_edge_cases() {
        let path = std::env::temp_dir().join(format!("rsclip-size-{}.png", std::process::id()));
        GrayImage::from_pixel(2, 2, Luma([128]))
            .save(&path)
            .unwrap();
        assert_eq!(read_image(&path).unwrap().dimensions(), (2, 2));
        let mut png = std::fs::read(&path).unwrap();
        png[16..20].copy_from_slice(&12_000_u32.to_be_bytes());
        png[20..24].copy_from_slice(&12_000_u32.to_be_bytes());
        let mut crc = !0_u32;
        for byte in &png[12..29] {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb88320 & (0_u32.wrapping_sub(crc & 1)));
            }
        }
        png[29..33].copy_from_slice(&(!crc).to_be_bytes());
        std::fs::write(&path, png).unwrap();
        assert!(
            read_image(&path)
                .unwrap_err()
                .to_string()
                .contains("image exceeds 100 megapixels")
        );
        std::fs::remove_file(path).unwrap();
        let gray = GrayImage::from_pixel(20, 10, Luma([0]));
        let (ink, w, pw) = crop_line(&gray, [f32::NEG_INFINITY, f32::NAN, f32::MAX, 1e30], 32);
        assert!(
            pw % 8 == 0 && w <= pw && !ink.is_empty() && decode_boxes(&[1.0; 5], 4, 3).is_empty()
        );
    }

    #[test]
    fn pipeline_components_ctc_order_and_dedup() {
        let mut data = vec![-1.0; 3 * 4 * 3];
        for i in [0, 1, 6, 7, 8] {
            data[i] = 1.0;
            let cy = (i / 4) as f32 * 2.0 + 1.0;
            data[12 + i] = cy;
            data[24 + i] = 8.0 - cy;
        }
        assert_eq!(
            decode_boxes(&data, 4, 3),
            vec![[-1.2, 0.0, 5.2, 8.0], [2.8, 0.0, 9.2, 8.0]]
        );
        let gray = GrayImage::from_pixel(40, 20, Luma([0]));
        let (ink, w, h) = page_input(&gray, 40, false);
        assert_eq!(
            (w, h, ink[0], ink[40], ink[20 * w]),
            (64, 32, 1.0, 0.0, 0.0)
        );
        let vocab: Vec<String> = ["a", "b", "ह", "ि"].map(str::to_string).to_vec();
        let (text, conf) = decode_ctc(&[1, 1, 0, 1, 2, 2, 3, 4], &[0.9; 8], &vocab).unwrap();
        assert!(text == "aabहि" && (conf - 0.9).abs() < 1e-6);
        assert_eq!(decode_ctc(&[1, 2], &[0.2, 0.3], &vocab).unwrap().0, "");
        assert!(decode_ctc(&[5], &[0.9], &vocab).is_err());
        let desired = [2, 0, 3, 1];
        let mut logits = vec![0.0; 16];
        for (pos, &i) in desired.iter().enumerate() {
            for &j in &desired[pos + 1..] {
                logits[i * 4 + j] = 10.0;
                logits[j * 4 + i] = -10.0;
            }
        }
        assert_eq!(decode_order(&logits, 4), desired);
        let mk = |bbox, text: &str| Line {
            bbox,
            text: text.into(),
            confidence: 0.99,
        };
        let mut lines = vec![
            mk([0.0, 0.0, 10.0, 10.0], "T"),
            mk([0.0, 0.0, 100.0, 10.0], "The text"),
            mk([0.0, 20.0, 10.0, 30.0], "T"),
            mk([0.0, 0.0, 10.0, 10.0], "Q"),
        ];
        remove_duplicate_fragments(&mut lines);
        assert_eq!(
            lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
            ["The text", "T", "Q"]
        );
    }
}
