//! Synthetic stereo 48 kHz CBR Opus. No device or encoder is needed at runtime.
//! Warm a libopus restricted-low-delay encoder for ten cycles with interleaved
//! S16 samples round(4096 * sin(2π * frequency * sample / 48000)), at 440 Hz
//! (left) and 660 Hz (right). Disable VBR, force stereo, encode at 128 kb/s.
//! Save the next full common phase cycle. At 20 ms it spans two 50 ms cycles.

use anyhow::{bail, ensure, Result};
use base64::{engine::general_purpose::STANDARD, Engine};

pub(super) fn surround_pcm(pcm: &mut [f32], channels: usize, phase: &mut u32) {
    let frequencies = [440.0, 660.0, 880.0, 100.0, 1100.0, 1320.0, 1540.0, 1760.0];
    for frame in pcm.chunks_exact_mut(channels) {
        for (sample, frequency) in frame.iter_mut().zip(frequencies) {
            *sample = 0.10 * (std::f32::consts::TAU * frequency * (*phase as f32 / 48_000.0)).sin();
        }
        *phase = (*phase + 1) % 48_000;
    }
}

pub(super) struct Tone {
    encoded: Vec<u8>,
    packet_bytes: usize,
    next: usize,
}

impl Tone {
    pub(super) fn new(milliseconds: u32, packet_bytes: usize) -> Result<Self> {
        let (code, packets) = match milliseconds {
            5 => (FIVE_MS, 10),
            10 => (TEN_MS, 5),
            20 => (TWENTY_MS, 5),
            _ => bail!("unsupported headless Opus packet duration"),
        };
        let encoded = STANDARD.decode(code)?;
        ensure!(
            encoded.len() == packet_bytes * packets,
            "invalid headless Opus fixture"
        );
        Ok(Self {
            encoded,
            packet_bytes,
            next: 0,
        })
    }

    pub(super) fn packet(&mut self) -> &[u8] {
        let first = self.next;
        let end = first + self.packet_bytes;
        self.next = if end == self.encoded.len() { 0 } else { end };
        &self.encoded[first..end]
    }
}

const FIVE_MS: &str = concat!(
    "7McHBSFeE6yLwWycJ5jHGjFMhCdRnRYY7zB0OmMzxzZSir6sCrY3h7K5wZjVGQMD+9RVdMz3tJQWn8l9NcMV9+QnSVI2gKqK",
    "GBm9Y6xyN1zsxew0lcsPPXv6B6kOPve7GMR1O4eMyl8h3ZwyciU8sC1Yd0iwJyPJZOkPqtSuCAzdyvLo10Guv9xPLDXw1F0o",
    "XBy88HK4aq5HsVsDE8zbW+zDTLcZlPjzjA/79U2oQR2OjA1uVbRcRMY6HzKRZu5C3I5pnT5HSpndKVDy2fzQ3n6w6+LqxgQG",
    "kql6+HrktT6ctHRjv8zAlkS+B0I66Ztc7MAPV8eeJwoxYpHSRw1i8kBOUKIoDE3CeJ6asMZgqCtpNavqfw4tCnKStQoOccLd",
    "bWpDpI1SC4IGLy5cy5zaXLBLk34NNz+WuvZhNDJCI1vswULgM6zJVkKM9Vs8C3N0CXL4pihVoMnquv9+KeppoHdJieVRduht",
    "Aw7Xu6eEwB2tqyqMgGsYBUizAk44rg6CLrXFcXEQOo5HxoLSzxezW+zGu5g62a979kDjVLQtnCLc3sQDuCDrdU9LqQ3w9gqh",
    "US60VFVNZIEZ8/n+Zm0WVQS7RtC7goBT9yXttiJaLOFu9N7AjzLOPtOcNQLQJzdb7MV5Yc5BYhZ+hCbKrvQzfPA+gXjC/cPy",
    "/IPUGjvihmczMPYF2yzMkTiwoNchxHz3jXx4Ni03mpE7RUmOB6pKq1hLfV51SliwdmK9Ls3gz1vswrDknvSCTvlL/iGrvZbQ",
    "xIHW8ctv+6J8MgQAFQe32RIreqcGngp817jMSQFndT6KjOJZuOVEkVyko1iFGrACUHtpPlkANHKkDYklTnBXWuzCKtcMJuba",
    "6mbej4+s6+fqiLN+0/VTwXAJjazhpNJfRf9COrpFsR+os0rC5uW3ySMLJn9a63Dh+Kni5bS2ndwTNI2ax4CdAOXG6nyTzI9c",
    "7MFCPwKU/cetvAHtfAbR93kwPfeIjPADomVqmuy3xG6eYOu+LhejRIWmp3IOR/k4b83qau7lqTlBWtxr4iHEzcia3+ZrrIwP",
    "dxnvcbf7S1o=",
);

const TEN_MS: &str = concat!(
    "9MN3q2TMLGYTUM4ESgK+THIG+FVBSyKG+zLbDMcL7C4g0dHbr+gkH95uNh9vGevZd2hwZzduES8FBY+4S5k57HM5/lg93hnJ",
    "ikiKAaHGEDEYdkHS6A+0pHK90Y3F6aMPZbuIsCA1D+pXCqt6Sw+RzNZWhscdLGYwC4xVGurN7n5bJF1B87gXSzsXWfhykHxX",
    "Ovx50CC8zZJ/lVN7yz+3W/TDd6tlVhwFqWmibs3EuyOTTfyL8NM4t1Hs7AXdrWO5SuIaD562VXBFyEdqU+y3BK3++PXBuikj",
    "9DrAnu5dOZJeTj2nwUPBH9xLy7CKDLnSEKsni3v0inEjNxqAqs+ceE5d4vqh3if9wnmmgddv7SteAbGCYiVNBohrRqyzwjox",
    "rXidESIuFqfXwIn7kpBF7P/q1A4fld4XPtY9Hgq3f1v0w4jfslLkBvZ3FXoJCYXgh/BZqHzDwparEqlXcsr4j6XNV8kecW2Y",
    "yRY+N+qctEk3jrihy2HD1cAh27FZdYKJRCii5lCeLcvyRqT5jw3e9O+UFbh6bf30uY7oY3cdxr7cowLGhVKiKzIXcoFLZp9r",
    "fboWGjS4XYuWYkYqovjJw/OfZrCLipOk51uVxj0JQtoIvOTt1nDkTW5EciHmbFtb9MOLw56Xwh51B9QQrggKH8KPflgmauAG",
    "Z/E8Hrl78vqLOf6u30vSo9AbcPjKt5SeWXx6swDrI50cJDddGMXmKwU6qiArwWvHBnAFQ/n/8w/F6Sxzs+m+k5d03xLlHYqr",
    "hC1rcQjnzAbVok0cHwsGXYznfPLyHO7FnLWJxEHCir/I2gr1dbDYio9Lv21aRXwezv9ee9McpQgk/u8vEbtPW/TDiO7569ZW",
    "/jpS0q46PiuWvTcOCjAuZ1MgXgemRrdkP6aIIM5i13KRG0fV53HRiqNSJqtIATrHIOl3T7PN8myAdIw7ZPoHQ9EApIgdzjwx",
    "W8LkFYO23wKNfYJk6Io6QC1LlM9B7WPqNZCFZ7Pdklipv9WGigfop+7nVMpXP9i5ncks2qrN7DjRQ2De6oITdQ/9sBbn+9s5",
    "qyQoJjaO51s=",
);

const TWENTY_MS: &str = concat!(
    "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",
    "3JFM9KgEUdjyBdK21bo7Ww==",
);
