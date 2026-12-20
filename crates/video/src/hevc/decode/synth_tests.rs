//! Hand-built bitstreams for coding tools libx265 never produces: tiles (uniform and explicit spacing,
//! with and without loop filtering across tile boundaries), PCM (with and without in-loop filtering),
//! multiple slices, dependent slice segments, long-term reference pictures and reference list
//! modification. A small CABAC encoder (9.3.5, informative) writes the slice data. The expected output
//! is known exactly where the in-loop filters leave the samples alone, and every stream is also checked
//! against ffmpeg (when present).

use crate::hevc::decode::Decoder;
use crate::hevc::decode::cabac::{Contexts, NEXT_STATE, RANGE_TAB_LPS, init_contexts};
use crate::hevc::decode::spec_tables::*;
use craft_media::bitstream::{BitWriter, escape_rbsp};

const W: usize = 96;
const H: usize = 64;
const CTB: usize = 16;
const WC: usize = W / CTB;
const HC: usize = H / CTB;

/// CABAC encoder.
struct Enc {
    w: BitWriter,
    low: u32,
    range: u32,
    outstanding: u32,
    first: bool,
    ctx: Contexts,
}

impl Enc {
    fn new(w: BitWriter, qp: i32, init_type: usize) -> Self {
        let mut ctx: Contexts = [0u8; NUM_CTX.next_power_of_two()];
        init_contexts(&mut ctx, qp, init_type);
        Enc { w, low: 0, range: 510, outstanding: 0, first: true, ctx }
    }
    fn reset_engine(&mut self) {
        self.low = 0;
        self.range = 510;
        self.outstanding = 0;
        self.first = true;
    }
    fn put(&mut self, b: u32) {
        if self.first {
            self.first = false;
        } else {
            self.w.write_bits(b, 1);
        }
        while self.outstanding > 0 {
            self.w.write_bits(1 - b, 1);
            self.outstanding -= 1;
        }
    }
    fn renorm(&mut self) {
        while self.range < 256 {
            if self.low < 256 {
                self.put(0);
            } else if self.low >= 512 {
                self.low -= 512;
                self.put(1);
            } else {
                self.low -= 256;
                self.outstanding += 1;
            }
            self.range <<= 1;
            self.low <<= 1;
        }
    }
    fn decision(&mut self, ctx: usize, bin: u32) {
        let s = self.ctx[ctx] as usize;
        let q = ((self.range >> 6) & 3) as usize;
        let lps = RANGE_TAB_LPS[s >> 1][q] as u32;
        self.range -= lps;
        if bin != (s & 1) as u32 {
            self.low += self.range;
            self.range = lps;
            self.ctx[ctx] = NEXT_STATE[s][1];
        } else {
            self.ctx[ctx] = NEXT_STATE[s][0];
        }
        self.renorm();
    }
    /// Bypass bin (9.3.4.3.4, encoder side).
    fn bypass(&mut self, bin: u32) {
        self.low <<= 1;
        if bin != 0 {
            self.low += self.range;
        }
        if self.low >= 1024 {
            self.put(1);
            self.low -= 1024;
        } else if self.low < 512 {
            self.put(0);
        } else {
            self.low -= 512;
            self.outstanding += 1;
        }
    }
    /// Terminating bin; a 1 flushes the engine (9.3.5.6) — its last written bit is the stop /
    /// alignment bit.
    fn terminate(&mut self, bin: u32) {
        self.range -= 2;
        if bin != 0 {
            self.low += self.range;
            self.range = 2;
            self.renorm();
            self.put((self.low >> 9) & 1);
            self.w.write_bits(((self.low >> 7) & 3) | 1, 2);
        } else {
            self.renorm();
        }
    }
}

/// Deterministic test content.
fn pattern(pic: u32, c: usize, x: usize, y: usize) -> u8 {
    let v = (x * (3 + c) + y * (5 + pic as usize) + ((x ^ y) & 7) * 9 + pic as usize * 37 + c * 50) % 200;
    (v + 20) as u8
}

struct Planes {
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

fn content(pic: u32) -> Planes {
    let mut p = Planes { y: vec![0; W * H], u: vec![0; W * H / 4], v: vec![0; W * H / 4] };
    for y in 0..H {
        for x in 0..W {
            p.y[y * W + x] = pattern(pic, 0, x, y);
        }
    }
    for y in 0..H / 2 {
        for x in 0..W / 2 {
            p.u[y * W / 2 + x] = pattern(pic, 1, x, y);
            p.v[y * W / 2 + x] = pattern(pic, 2, x, y);
        }
    }
    p
}

fn nal(t: u8, rbsp: &[u8]) -> Vec<u8> {
    let mut out = vec![0, 0, 0, 1, t << 1, 1];
    out.extend(escape_rbsp(rbsp));
    out
}

/// profile_tier_level(): Main (`rext` false) or Format Range Extensions.
fn ptl(w: &mut BitWriter, rext: bool) {
    w.write_bits(0, 2); // profile_space
    w.write_bits(0, 1); // tier
    if rext {
        w.write_bits(4, 5); // Format Range Extensions
        w.write_bits(0x0800_0000, 32); // compatibility flag 4
    } else {
        w.write_bits(1, 5); // Main
        w.write_bits(0x6000_0000, 32); // compatibility flags 1, 2
    }
    w.write_bits(0b1001, 4); // progressive, interlaced, non_packed, frame_only
    w.write_bits(0, 32);
    w.write_bits(0, 11);
    w.write_bits(0, 1);
    w.write_bits(93, 8); // level 3.1
}

fn vps() -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_bits(0, 4);
    w.write_bits(3, 2); // base layer internal / available
    w.write_bits(0, 6);
    w.write_bits(0, 3);
    w.write_bits(1, 1);
    w.write_bits(0xffff, 16);
    ptl(&mut w, false);
    w.write_bits(1, 1);
    w.write_ue(4);
    w.write_ue(0);
    w.write_ue(0);
    w.write_bits(0, 6);
    w.write_ue(0);
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.rbsp_trailing();
    nal(32, &w.finish())
}

pub(crate) fn sps(pcm_loop_filter_disabled: bool) -> Vec<u8> {
    sps_profile(pcm_loop_filter_disabled, false)
}

/// [`sps`] with the Main or (`rext`) the Format Range Extensions profile.
fn sps_profile(pcm_loop_filter_disabled: bool, rext: bool) -> Vec<u8> {
    sps_format(pcm_loop_filter_disabled, rext, 1, 0)
}

/// [`sps_profile`] with chroma_format_idc `chroma` (1 or 2) and max_transform_hierarchy_depth_intra
/// `intra_depth`.
fn sps_format(pcm_loop_filter_disabled: bool, rext: bool, chroma: u32, intra_depth: u32) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_bits(0, 4);
    w.write_bits(0, 3);
    w.write_bits(1, 1);
    ptl(&mut w, rext);
    w.write_ue(0); // sps id
    w.write_ue(chroma); // chroma_format_idc
    w.write_ue(W as u32);
    w.write_ue(H as u32);
    w.write_bits(0, 1); // conformance window
    w.write_ue(0);
    w.write_ue(0);
    w.write_ue(4); // log2_max_poc_lsb = 8
    w.write_bits(1, 1);
    w.write_ue(4); // max_dec_pic_buffering_minus1
    w.write_ue(0);
    w.write_ue(0);
    w.write_ue(0); // min CB 8
    w.write_ue(1); // CTB 16
    w.write_ue(0); // min TB 4
    w.write_ue(2); // max TB 16
    w.write_ue(0); // max_transform_hierarchy_depth_inter
    w.write_ue(intra_depth);
    w.write_bits(0, 1); // scaling lists
    w.write_bits(0, 1); // amp
    w.write_bits(0, 1); // sao
    w.write_bits(1, 1); // pcm
    w.write_bits(7, 4);
    w.write_bits(7, 4);
    w.write_ue(0); // min PCM 8
    w.write_ue(1); // max PCM 16
    w.write_bits(pcm_loop_filter_disabled as u32, 1);
    w.write_ue(0); // num_short_term_ref_pic_sets
    w.write_bits(1, 1); // long_term_ref_pics_present
    w.write_ue(0);
    w.write_bits(0, 1); // temporal mvp
    w.write_bits(0, 1); // strong intra smoothing
    w.write_bits(0, 1); // vui
    w.write_bits(0, 1); // extensions
    w.rbsp_trailing();
    nal(33, &w.finish())
}

/// Tile layout: None = no tiles; Some((column widths, row heights, uniform, across)).
type Tiles = Option<(Vec<usize>, Vec<usize>, bool, bool)>;

fn pps(id: u32, tiles: &Tiles, lists_mod: bool) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_ue(id);
    w.write_ue(0);
    w.write_bits(1, 1); // dependent slice segments enabled
    w.write_bits(0, 1);
    w.write_bits(0, 3);
    w.write_bits(0, 1); // sign hiding
    w.write_bits(0, 1); // cabac_init_present
    w.write_ue(0);
    w.write_ue(0);
    w.write_se(0); // init_qp 26
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.write_bits(0, 1); // cu_qp_delta
    w.write_se(0);
    w.write_se(0);
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.write_bits(0, 1); // transquant bypass
    w.write_bits(tiles.is_some() as u32, 1);
    w.write_bits(0, 1); // entropy coding sync
    if let Some((cols, rows, uniform, across)) = tiles {
        w.write_ue(cols.len() as u32 - 1);
        w.write_ue(rows.len() as u32 - 1);
        w.write_bits(*uniform as u32, 1);
        if !uniform {
            for c in &cols[..cols.len() - 1] {
                w.write_ue(*c as u32 - 1);
            }
            for r in &rows[..rows.len() - 1] {
                w.write_ue(*r as u32 - 1);
            }
        }
        w.write_bits(*across as u32, 1);
    }
    w.write_bits(1, 1); // loop filter across slices
    w.write_bits(0, 1); // deblocking control
    w.write_bits(0, 1); // scaling list
    w.write_bits(lists_mod as u32, 1);
    w.write_ue(0);
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.rbsp_trailing();
    nal(34, &w.finish())
}

/// Tile scan order of CTB raster addresses and the tile index of each CTB (6.5.1).
fn tile_scan(tiles: &Tiles) -> (Vec<usize>, Vec<usize>) {
    let (cols, rows) = match tiles {
        Some((c, r, _, _)) => (c.clone(), r.clone()),
        None => (vec![WC], vec![HC]),
    };
    let mut order = Vec::new();
    let mut tile = vec![0; WC * HC];
    let mut t = 0;
    let mut y0 = 0;
    for &rh in &rows {
        let mut x0 = 0;
        for &cw in &cols {
            for y in y0..y0 + rh {
                for x in x0..x0 + cw {
                    order.push(y * WC + x);
                    tile[y * WC + x] = t;
                }
            }
            t += 1;
            x0 += cw;
        }
        y0 += rh;
    }
    (order, tile)
}

#[derive(Clone, Copy, PartialEq)]
enum Cu {
    Pcm,
    Skip,
}

/// One slice segment: first CTB index in tile scan, number of CTBs, dependent flag.
struct Segment {
    start: usize,
    len: usize,
    dependent: bool,
}

struct PicDesc {
    nal_type: u8,
    poc: u32,
    intra: bool,
    cu: Cu,
    pps_id: u32,
    /// st RPS: (delta, used) negative pictures.
    st: Vec<(i32, bool)>,
    /// long-term: (poc lsb, used).
    lt: Vec<(u32, bool)>,
    num_ref: u32,
    list_entry: Option<Vec<u32>>,
    segments: Vec<Segment>,
}

/// Write the slice segment NAL units of a picture.
fn encode_picture(d: &PicDesc, tiles: &Tiles, pcm_content: &Planes, out: &mut Vec<u8>, saved: &mut Option<Contexts>) {
    let (order, tile_of) = tile_scan(tiles);
    let qp = 26;
    let init_type = if d.intra { 0 } else { 1 };
    for seg in &d.segments {
        // slice data first (entry points go into the header)
        let mut e = Enc::new(BitWriter::new(), qp, init_type);
        if seg.dependent {
            e.ctx = saved.expect("contexts of the previous segment");
        }
        let mut starts = vec![0usize];
        for k in seg.start..seg.start + seg.len {
            let rs = order[k];
            let (rx, ry) = (rs % WC, rs / WC);
            // the first CTU of a tile always starts from initialised contexts (9.3.1)
            if k > 0 && tile_of[rs] != tile_of[order[k - 1]] {
                init_contexts(&mut e.ctx, qp, init_type);
            }
            e.decision(SPLIT_CU, 0);
            match d.cu {
                Cu::Pcm => {
                    if !d.intra {
                        e.decision(CU_SKIP, 0);
                        e.decision(PRED_MODE, 1);
                    }
                    e.terminate(1); // pcm_flag
                    e.w.align_zero();
                    for y in 0..CTB {
                        for x in 0..CTB {
                            e.w.write_bits(pcm_content.y[(ry * CTB + y) * W + rx * CTB + x] as u32, 8);
                        }
                    }
                    for plane in [&pcm_content.u, &pcm_content.v] {
                        for y in 0..CTB / 2 {
                            for x in 0..CTB / 2 {
                                e.w.write_bits(plane[(ry * CTB / 2 + y) * W / 2 + rx * CTB / 2 + x] as u32, 8);
                            }
                        }
                    }
                    e.reset_engine();
                }
                Cu::Skip => {
                    // all CUs are skipped: ctxInc = available left + available above (single tile / slice)
                    let inc = (rx > 0) as usize + (ry > 0) as usize;
                    e.decision(CU_SKIP + inc, 1);
                }
            }
            let last = k + 1 == seg.start + seg.len;
            e.terminate(last as u32);
            if last {
                e.w.align_zero();
            } else if tile_of[order[k + 1]] != tile_of[rs] {
                e.terminate(1); // end_of_subset_one_bit
                e.w.align_zero();
                starts.push(e.w.bit_len() / 8);
                e.reset_engine();
            }
        }
        *saved = Some(e.ctx);
        let data = e.w.finish();
        // header, iterating until the entry point offsets (measured on the escaped NAL) are stable
        let mut offsets: Vec<u32> = starts.windows(2).map(|s| (s[1] - s[0]) as u32).collect();
        loop {
            let mut w = BitWriter::new();
            let first = seg.start == 0;
            w.write_bit(first);
            if (16..=23).contains(&d.nal_type) {
                w.write_bit(false);
            }
            w.write_ue(d.pps_id);
            if !first {
                w.write_bit(seg.dependent);
                w.write_bits(order[seg.start] as u32, 5); // Ceil(Log2(24)) bits
            }
            if !seg.dependent {
                w.write_ue(if d.intra { 2 } else { 1 });
                if d.nal_type != 19 && d.nal_type != 20 {
                    w.write_bits(d.poc & 255, 8);
                    w.write_bit(false); // short_term_ref_pic_set_sps_flag
                    w.write_ue(d.st.len() as u32);
                    w.write_ue(0);
                    let mut prev = 0;
                    for &(dp, used) in &d.st {
                        w.write_ue((prev - dp - 1) as u32);
                        w.write_bit(used);
                        prev = dp;
                    }
                    w.write_ue(d.lt.len() as u32);
                    for &(lsb, used) in &d.lt {
                        w.write_bits(lsb, 8);
                        w.write_bit(used);
                        w.write_bit(false);
                    }
                }
                if !d.intra {
                    w.write_bit(true); // num_ref_idx_active_override_flag
                    w.write_ue(d.num_ref - 1);
                    let total = d.st.iter().filter(|s| s.1).count() + d.lt.iter().filter(|l| l.1).count();
                    // PPS 1 has lists_modification_present_flag set
                    if d.list_entry.is_none() && d.pps_id == 1 && total > 1 {
                        w.write_bit(false);
                    }
                    if let Some(e) = &d.list_entry {
                        w.write_bit(true);
                        let bits = 32 - (total as u32 - 1).leading_zeros();
                        for &v in e {
                            w.write_bits(v, bits);
                        }
                    }
                    w.write_ue(4); // five_minus_max_num_merge_cand
                }
                w.write_se(0); // slice_qp_delta
                w.write_bit(true); // slice_loop_filter_across_slices_enabled_flag
            }
            if tiles.is_some() {
                w.write_ue(offsets.len() as u32);
                if !offsets.is_empty() {
                    w.write_ue(31);
                    for &o in &offsets {
                        w.write_bits(o - 1, 32);
                    }
                }
            }
            w.write_bit(true);
            w.align_zero();
            let mut rbsp = w.finish();
            let hdr_len = rbsp.len();
            rbsp.extend_from_slice(&data);
            // escaped position of every substream start
            let esc_pos = |idx: usize| escape_rbsp(&rbsp[..idx]).len();
            let s: Vec<usize> = starts.iter().map(|&s| esc_pos(hdr_len + s)).collect();
            let new: Vec<u32> = s.windows(2).map(|p| (p[1] - p[0]) as u32).collect();
            if new == offsets {
                out.extend(nal(d.nal_type, &rbsp));
                break;
            }
            offsets = new;
        }
    }
}

fn whole(n: usize) -> Vec<Segment> {
    vec![Segment { start: 0, len: n, dependent: false }]
}

/// Tiny parsed-picture fixture for missing-reference storage regressions in the decoder.
pub(crate) fn missing_reference_picture(poc: u32, deltas: &[i32]) -> Vec<u8> {
    let mut stream = Vec::new();
    stream.extend(vps());
    stream.extend(sps(true));
    stream.extend(pps(0, &None, false));
    let picture = PicDesc {
        nal_type: 1,
        poc,
        intra: deltas.is_empty(),
        cu: if deltas.is_empty() { Cu::Pcm } else { Cu::Skip },
        pps_id: 0,
        st: deltas.iter().map(|&d| (d, true)).collect(),
        lt: vec![],
        num_ref: deltas.len() as u32,
        list_entry: None,
        segments: whole(WC * HC),
    };
    encode_picture(&picture, &None, &content(0), &mut stream, &mut None);
    stream
}

/// Encode the test sequence; returns the stream and the exact expected pictures (when the PCM samples
/// are not filtered).
fn sequence(tiles: &Tiles, pcm_lf_disabled: bool, segments: Vec<Segment>) -> (Vec<u8>, Vec<Planes>) {
    let mut s = Vec::new();
    s.extend(vps());
    s.extend(sps(pcm_lf_disabled));
    s.extend(pps(0, tiles, false));
    s.extend(pps(1, &None, true));
    let n = WC * HC;
    let mut saved = None;
    let c0 = content(0);
    let c1 = content(1);
    // 0: IDR, PCM, tiles / slices / dependent segments
    let p0 = PicDesc { nal_type: 19, poc: 0, intra: true, cu: Cu::Pcm, pps_id: 0, st: vec![], lt: vec![], num_ref: 0, list_entry: None, segments };
    encode_picture(&p0, tiles, &c0, &mut s, &mut saved);
    // 1: intra TRAIL_R keeping picture 0 as a long-term reference (not used by this picture)
    let p1 = PicDesc {
        nal_type: 1,
        poc: 1,
        intra: true,
        cu: Cu::Pcm,
        pps_id: 1,
        st: vec![],
        lt: vec![(0, false)],
        num_ref: 0,
        list_entry: None,
        segments: whole(n),
    };
    encode_picture(&p1, &None, &c1, &mut s, &mut saved);
    // 2: P, all skip, RefPicList0 = { LT picture 0 } -> a copy of picture 0
    let p2 = PicDesc {
        nal_type: 1,
        poc: 2,
        intra: false,
        cu: Cu::Skip,
        pps_id: 1,
        st: vec![(-1, false)],
        lt: vec![(0, true)],
        num_ref: 1,
        list_entry: None,
        segments: whole(n),
    };
    encode_picture(&p2, &None, &c1, &mut s, &mut saved);
    // 3: P, all skip, list modification puts the long-term picture first -> picture 0 again
    let p3 = PicDesc {
        nal_type: 1,
        poc: 3,
        intra: false,
        cu: Cu::Skip,
        pps_id: 1,
        st: vec![(-1, true), (-2, true)],
        lt: vec![(0, true)],
        num_ref: 3,
        list_entry: Some(vec![2, 0, 1]),
        segments: whole(n),
    };
    encode_picture(&p3, &None, &c1, &mut s, &mut saved);
    // 4: P, all skip, default list order: refIdx 0 = picture 3 (a copy of picture 0)
    let p4 = PicDesc {
        nal_type: 1,
        poc: 4,
        intra: false,
        cu: Cu::Skip,
        pps_id: 1,
        st: vec![(-1, true), (-3, true)],
        lt: vec![(0, true)],
        num_ref: 2,
        list_entry: None,
        segments: whole(n),
    };
    encode_picture(&p4, &None, &c1, &mut s, &mut saved);
    let expect = vec![content(0), content(1), content(0), content(0), content(0)];
    (s, expect)
}

fn decode_all(stream: &[u8], threads: usize) -> Vec<crate::hevc::decode::Picture> {
    decode_all_cfg(stream, threads, None).0
}

/// Decode with decoding inside pictures forced on / off (None: the decoder's choice).
fn decode_all_cfg(stream: &[u8], threads: usize, intra: Option<bool>) -> (Vec<crate::hevc::decode::Picture>, crate::hevc::decode::DecodeStats) {
    let mut dec = Decoder::with_threads(threads);
    dec.set_intra_picture_parallel(intra);
    let mut pics = dec.decode(stream, 0).expect("decode");
    pics.extend(dec.flush());
    assert!(dec.take_error().is_none());
    (pics, dec.stats())
}

fn as_u8(p: &crate::hevc::decode::Plane) -> &[u8] {
    p.as_u8().expect("8-bit output")
}

/// Compare with ffmpeg's decode of the same stream (skipped when ffmpeg is absent).
fn check_ffmpeg(name: &str, stream: &[u8], pics: &[crate::hevc::decode::Picture]) {
    let Some(ff) = craft_media_testkit::ffmpeg_or_skip(name) else { return };
    let dir = craft_media_testkit::fixtures_dir("hevc");
    let src = craft_media_testkit::temp_path(&dir.join(format!("synth_{name}.hevc")));
    let yuv = craft_media_testkit::temp_path(&dir.join(format!("synth_{name}.yuv")));
    std::fs::write(&src, stream).unwrap();
    let st = std::process::Command::new(ff)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&src)
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt"])
        .arg(if pics.first().is_some_and(|p| p.chroma == crate::hevc::decode::ChromaFormat::C422) { "yuv422p" } else { "yuv420p" })
        .arg(&yuv)
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg failed on {name}");
    let r = std::fs::read(&yuv).unwrap();
    let fs = pics.first().map_or(W * H * 3 / 2, |p| as_u8(&p.y).len() + as_u8(&p.u).len() + as_u8(&p.v).len());
    assert_eq!(r.len(), fs * pics.len(), "{name}: ffmpeg decoded {} frames", r.len() / fs);
    for (i, p) in pics.iter().enumerate() {
        let f = &r[i * fs..(i + 1) * fs];
        let mut ours = as_u8(&p.y).to_vec();
        ours.extend_from_slice(as_u8(&p.u));
        ours.extend_from_slice(as_u8(&p.v));
        if ours != f {
            let k = ours.iter().zip(f).position(|(a, b)| a != b).unwrap();
            panic!("{name}: picture {i} differs from ffmpeg at byte {k}: {} vs {}", ours[k], f[k]);
        }
    }
    let _ = std::fs::remove_file(&yuv);
    let _ = std::fs::remove_file(&src);
}

fn run(name: &str, tiles: Tiles, pcm_lf_disabled: bool, segments: Vec<Segment>) {
    let (stream, expect) = sequence(&tiles, pcm_lf_disabled, segments);
    if let Ok(d) = std::env::var("HEVC_SYNTH_DUMP") {
        std::fs::write(format!("{d}/{name}.hevc"), &stream).unwrap();
    }
    for threads in [1, 4] {
        let pics = decode_all(&stream, threads);
        assert_eq!(pics.len(), expect.len(), "{name}");
        for (i, (p, e)) in pics.iter().zip(&expect).enumerate() {
            assert_eq!(p.poc, i as i32);
            if pcm_lf_disabled {
                assert!(as_u8(&p.y) == &e.y[..], "{name}: picture {i} luma");
                assert!(as_u8(&p.u) == &e.u[..] && as_u8(&p.v) == &e.v[..], "{name}: picture {i} chroma");
            }
        }
        if threads == 1 {
            check_ffmpeg(name, &stream, &pics);
        }
    }
    // tiles on several threads, or (no tiles) filters running next to the parsing thread: the
    // same pictures as one thread
    let serial = decode_all(&stream, 1);
    for threads in [2, 3, 8] {
        let (pics, stats) = decode_all_cfg(&stream, threads, Some(true));
        // (without the thread pool everything is decoded on the calling thread)
        assert!(stats.parallel_pictures > 0 || cfg!(not(feature = "threads")), "{name}: no picture decoded in parallel");
        for (i, (a, b)) in pics.iter().zip(&serial).enumerate() {
            assert!(a.y == b.y && a.u == b.u && a.v == b.v, "{name} (threads {threads}): picture {i} differs from one thread");
        }
        assert_eq!(pics.len(), serial.len(), "{name}");
    }
}

#[test]
fn pcm_long_term_refs_list_modification() {
    run("pcm_lt", None, true, whole(WC * HC));
}

#[test]
fn pcm_deblocked_single_tile() {
    run("pcm_dbk", None, false, whole(WC * HC));
}

#[test]
fn tiles_uniform_exact() {
    run("tiles_uniform", Some((vec![2, 2, 2], vec![2, 2], true, true)), true, whole(WC * HC));
}

#[test]
fn tiles_explicit_filter_across() {
    run("tiles_across", Some((vec![1, 3, 2], vec![1, 3], false, true)), false, whole(WC * HC));
}

#[test]
fn tiles_explicit_no_filter_across() {
    run("tiles_no_across", Some((vec![2, 3, 1], vec![3, 1], false, false)), false, whole(WC * HC));
}

#[test]
fn tiles_slices_and_dependent_segments() {
    // tiles 2x2 (3x2 CTBs each): slice 0 = tiles 0-1, slice 1 = tiles 2-3 split into three segments,
    // the dependent ones starting inside a tile (context restore) and at a tile start
    let segs = vec![
        Segment { start: 0, len: 12, dependent: false },
        Segment { start: 12, len: 2, dependent: false },
        Segment { start: 14, len: 4, dependent: true },
        Segment { start: 18, len: 6, dependent: true },
    ];
    run("tiles_slices", Some((vec![3, 3], vec![2, 2], true, false)), false, segs);
}

#[test]
fn slices_without_tiles() {
    let segs = vec![
        Segment { start: 0, len: 7, dependent: false },
        Segment { start: 7, len: 9, dependent: true },
        Segment { start: 16, len: 8, dependent: false },
    ];
    run("slices", None, false, segs);
}

/// Decode with a memory budget of `budget` bytes; true if every picture came out without error.
fn decodes_within(stream: &[u8], budget: u64) -> bool {
    let mut dec = Decoder::with_threads(1);
    dec.set_memory_budget(budget);
    let mut pics = match dec.decode(stream, 0) {
        Ok(p) => p,
        Err(_) => return false,
    };
    pics.extend(dec.flush());
    dec.take_error().is_none() && pics.len() == 5
}

#[test]
fn picture_store_is_checked_against_the_memory_budget() {
    let (stream, _) = sequence(&None, true, whole(WC * HC));
    let sps_nal = sps(true);
    let parsed = crate::hevc::decode::params::Sps::parse(&craft_media::bitstream::unescape_rbsp(&sps_nal[6..])).unwrap();
    // 96x64 4:2:0 in 16-bit samples; the decoder holds the DPB, the current picture and up to
    // threads + 2 in flight.
    let one = (W * H + 2 * (W / 2) * (H / 2)) as u64 * 2;
    let pictures = u64::from(parsed.max_dec_pic_buffering) + 1 + 3;
    assert!(decodes_within(&stream, pictures * one));
    assert!(!decodes_within(&stream, pictures * one - 1));
    assert!(decodes_within(&stream, crate::budget::DECODE_MEMORY_BUDGET));
}

#[test]
fn hvcc_accepts_generated_vps_sps_and_pps() {
    let sets = [vps(), sps(true), pps(0, &None, false)];
    let mut hvcc = vec![0; 23];
    hvcc[0] = 1;
    hvcc[22] = sets.len() as u8;
    for (kind, set) in [32, 33, 34].into_iter().zip(sets) {
        let nal = &set[4..];
        hvcc.extend_from_slice(&[kind, 0, 1]);
        hvcc.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        hvcc.extend_from_slice(nal);
    }
    assert!(Decoder::from_hvcc(&hvcc).is_ok());
}

#[test]
fn hvcc_rejects_a_valid_picture_slice_without_starting_a_picture() {
    let sets = [vps(), sps(true), pps(0, &None, false)];
    let mut stream = Vec::new();
    let mut saved = None;
    encode_picture(
        &PicDesc {
            nal_type: 19,
            poc: 0,
            intra: true,
            cu: Cu::Pcm,
            pps_id: 0,
            st: vec![],
            lt: vec![],
            num_ref: 0,
            list_entry: None,
            segments: whole(WC * HC),
        },
        &None,
        &content(0),
        &mut stream,
        &mut saved,
    );

    let mut hvcc = vec![0; 23];
    hvcc[0] = 1;
    hvcc[22] = 4;
    for (kind, set) in [32, 33, 34].into_iter().zip(sets) {
        let nal = &set[4..];
        hvcc.extend_from_slice(&[kind, 0, 1]);
        hvcc.extend_from_slice(&(nal.len() as u16).to_be_bytes());
        hvcc.extend_from_slice(nal);
    }
    let slice = &stream[4..];
    hvcc.extend_from_slice(&[19, 0, 1]);
    hvcc.extend_from_slice(&(slice.len() as u16).to_be_bytes());
    hvcc.extend_from_slice(slice);

    let mut decoder = Decoder::with_threads(1);
    assert!(decoder.configure_hvcc(&hvcc).is_err());
    assert!(decoder.flush().is_empty());
    assert_eq!(decoder.stats().pictures, 0);
}

/// The RBSP of a minimal PPS (no transform skip) with a pps_range_extension(): CU chroma QP
/// offset lists when `list` is (diff_cu_chroma_qp_offset_depth, chroma_qp_offset_list_len_minus1,
/// entry) (every entry (entry, -entry)), and the SAO offset scales.
fn pps_rbsp_rext(list: Option<(u32, u32, i32)>, sao_scale: (u32, u32)) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_ue(0); // pps_pic_parameter_set_id
    w.write_ue(0); // pps_seq_parameter_set_id
    w.write_bits(0, 1); // dependent slice segments
    w.write_bits(0, 1); // output flag present
    w.write_bits(0, 3); // num_extra_slice_header_bits
    w.write_bits(0, 1); // sign data hiding
    w.write_bits(0, 1); // cabac_init_present
    w.write_ue(0);
    w.write_ue(0);
    w.write_se(0); // init_qp 26
    w.write_bits(0, 1); // constrained intra
    w.write_bits(0, 1); // transform skip
    w.write_bits(0, 1); // cu_qp_delta
    w.write_se(0);
    w.write_se(0);
    w.write_bits(0, 1); // slice chroma qp offsets present
    w.write_bits(0, 1); // weighted pred
    w.write_bits(0, 1); // weighted bipred
    w.write_bits(0, 1); // transquant bypass
    w.write_bits(0, 1); // tiles
    w.write_bits(0, 1); // entropy coding sync
    w.write_bits(1, 1); // loop filter across slices
    w.write_bits(0, 1); // deblocking control
    w.write_bits(0, 1); // scaling list
    w.write_bits(0, 1); // lists modification
    w.write_ue(0); // log2_parallel_merge_level - 2
    w.write_bits(0, 1); // slice header extension
    w.write_bits(1, 1); // pps_extension_present
    w.write_bits(0x80, 8); // pps_range_extension_flag only
    w.write_bits(0, 1); // cross_component_prediction
    w.write_bit(list.is_some()); // chroma_qp_offset_list_enabled_flag
    if let Some((depth, len_minus1, entry)) = list {
        w.write_ue(depth);
        w.write_ue(len_minus1);
        for _ in 0..=len_minus1.min(7) {
            w.write_se(entry);
            w.write_se(-entry);
        }
    }
    w.write_ue(sao_scale.0); // log2_sao_offset_scale_luma
    w.write_ue(sao_scale.1); // log2_sao_offset_scale_chroma
    w.rbsp_trailing();
    w.finish()
}

/// SAO offsets are applied unscaled, so a PPS scaling them (a range-extension tool) must be
/// refused rather than decoded to wrong samples, also when the SAO scales follow a CU chroma QP
/// offset list; a range extension that enables nothing else is fine.
#[test]
fn a_pps_scaling_sao_offsets_is_unsupported() {
    use crate::hevc::decode::params::Pps;
    for list in [None, Some((0, 0, 3)), Some((1, 0, -4))] {
        let plain = Pps::parse(&pps_rbsp_rext(list, (0, 0))).expect("parses");
        assert!(plain.check_supported().is_ok(), "{list:?}");
        assert_eq!(plain.rext.chroma_qp_offset_list.is_some(), list.is_some());
        for sao in [(1, 0), (0, 2)] {
            let pps = Pps::parse(&pps_rbsp_rext(list, sao)).expect("parses");
            let err = pps.check_supported().expect_err("SAO offset scaling refused").to_string();
            assert!(err.contains("SAO offset scaling"), "{list:?} {sao:?}: {err}");
        }
    }
}

/// The CU chroma QP offset list is bounded (at most 6 entries of -12..=12, a depth of at most 3)
/// before it is stored, and parsing then continues in step with the SAO scales after it.
#[test]
fn chroma_qp_offset_list_is_bounded() {
    use crate::hevc::decode::params::Pps;
    let parse = |depth, len_minus1, entry| Pps::parse(&pps_rbsp_rext(Some((depth, len_minus1, entry)), (0, 0)));
    let full = parse(3, 5, 12).expect("6 entries, depth 3");
    let list = full.rext.chroma_qp_offset_list.expect("list");
    assert_eq!(list.entries.len(), 6);
    assert!(list.entries.iter().all(|&e| e == (12, -12)));
    assert!(parse(0, 0, -12).is_ok());
    assert!(parse(0, 6, 0).is_err(), "7 entries");
    assert!(parse(0, u32::MAX, 0).is_err(), "huge chroma_qp_offset_list_len_minus1");
    assert!(parse(0, 0, 13).is_err() && parse(0, 0, -13).is_err(), "entry out of range");
    assert!(parse(4, 0, 0).is_err() && parse(u32::MAX, 0, 0).is_err(), "depth out of range");
}

// CU chroma QP offsets (pps_range_extension() chroma_qp_offset_list, 7.3.8.12): intra pictures of
// 8x8 CUs (four per CTB) whose chroma blocks carry a single DC coefficient, so the chroma QP shows
// in the samples. A stream signalling the offsets per CU must decode exactly like one giving the
// same offsets per slice (slice_cb_qp_offset / slice_cr_qp_offset, which, like CuQpOffsetCb / Cr,
// the deblocking filter ignores), and differently from one without them.

/// One CU: transquant bypass, chroma cbfs (both or none), the cu_chroma_qp_offset_flag and the
/// CuQpDeltaVal (-4..=4) it codes when that syntax is read in it, and the sign of its chroma
/// coefficients.
#[derive(Default)]
struct CqpCu {
    bypass: bool,
    cbf_c: bool,
    flag: bool,
    qp_delta: i32,
    sign: u32,
    /// Transform tree split into four 4x4 luma blocks (needs [`CqpFormat::split_tu`]); the chroma
    /// blocks then belong to the fourth, and the offset syntax sits in the first with a cbf.
    split: bool,
    /// Luma residual in transform block i (bit i) of a split tree.
    luma: u8,
    /// 4:2:2: chroma residual in the lower chroma block only.
    lower_only: bool,
}

/// Picture format of a [`cqp_stream_fmt`] stream: 4:2:2 instead of 4:2:0, and transform trees
/// that may split (max_transform_hierarchy_depth_intra 1).
#[derive(Clone, Copy, Default)]
struct CqpFormat {
    c422: bool,
    split_tu: bool,
}

/// One slice: CTBs `start..start + len` (raster), its slice chroma QP offsets and its
/// cu_chroma_qp_offset_enabled_flag (None: the PPS has no list).
struct CqpSlice {
    start: usize,
    len: usize,
    slice_c: (i32, i32),
    cu_enabled: Option<bool>,
}

/// PPS: transquant bypass and slice chroma QP offsets enabled, PPS chroma offsets (2, -3), luma QP
/// deltas with diff_cu_qp_delta_depth `qp_delta_depth` when given, and a one-entry CU chroma QP
/// offset list (depth, entry) when given.
fn pps_cqp(list: Option<(u32, (i32, i32))>, qp_delta_depth: Option<u32>) -> Vec<u8> {
    let mut w = BitWriter::new();
    w.write_ue(0);
    w.write_ue(0);
    w.write_bits(0, 1); // dependent slice segments
    w.write_bits(0, 1);
    w.write_bits(0, 3);
    w.write_bits(0, 1); // sign hiding
    w.write_bits(0, 1); // cabac_init_present
    w.write_ue(0);
    w.write_ue(0);
    w.write_se(0); // init_qp 26
    w.write_bits(0, 1);
    w.write_bits(0, 1); // transform skip
    w.write_bit(qp_delta_depth.is_some()); // cu_qp_delta_enabled_flag
    if let Some(d) = qp_delta_depth {
        w.write_ue(d);
    }
    w.write_se(2); // pps_cb_qp_offset
    w.write_se(-3); // pps_cr_qp_offset
    w.write_bits(1, 1); // pps_slice_chroma_qp_offsets_present_flag
    w.write_bits(0, 1);
    w.write_bits(0, 1);
    w.write_bits(1, 1); // transquant bypass
    w.write_bits(0, 1); // tiles
    w.write_bits(0, 1); // entropy coding sync
    w.write_bits(1, 1); // loop filter across slices
    w.write_bits(0, 1); // deblocking control
    w.write_bits(0, 1); // scaling list
    w.write_bits(0, 1); // lists modification
    w.write_ue(0);
    w.write_bits(0, 1); // slice header extension
    w.write_bit(list.is_some()); // pps_extension_present
    if let Some((depth, (cb, cr))) = list {
        w.write_bits(0x80, 8); // pps_range_extension_flag only
        w.write_bits(0, 1); // cross_component_prediction
        w.write_bits(1, 1); // chroma_qp_offset_list_enabled_flag
        w.write_ue(depth);
        w.write_ue(0); // chroma_qp_offset_list_len_minus1
        w.write_se(cb);
        w.write_se(cr);
        w.write_ue(0);
        w.write_ue(0);
    }
    w.rbsp_trailing();
    nal(34, &w.finish())
}

/// An IDR picture of `slices` whose CUs are given by `cu(ctb, index in the CTB)`; chroma
/// quantization groups are CTBs (list depth 0) or CUs (1), and so are luma quantization groups
/// (`qp_delta_depth`; None: no QP deltas). Returns the whole stream.
fn cqp_stream(list: Option<(u32, (i32, i32))>, qp_delta_depth: Option<u32>, slices: &[CqpSlice], cu: &dyn Fn(usize, usize) -> CqpCu) -> Vec<u8> {
    cqp_stream_fmt(CqpFormat::default(), list, qp_delta_depth, slices, cu)
}

/// [`cqp_stream`] in picture format `fmt`.
fn cqp_stream_fmt(
    fmt: CqpFormat,
    list: Option<(u32, (i32, i32))>,
    qp_delta_depth: Option<u32>,
    slices: &[CqpSlice],
    cu: &dyn Fn(usize, usize) -> CqpCu,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(vps());
    // (a PPS range extension belongs to a range-extensions profile; ffmpeg reads it only there)
    out.extend(sps_format(false, true, if fmt.c422 { 2 } else { 1 }, fmt.split_tu as u32));
    out.extend(pps_cqp(list, qp_delta_depth));
    let depth = list.map_or(0, |(d, _)| d);
    for sl in slices {
        let mut e = Enc::new(BitWriter::new(), 26, 0);
        for rs in sl.start..sl.start + sl.len {
            let (rx, ry) = (rs % WC, rs / WC);
            // ctxInc: left / above CTB in the slice, whose CUs are deeper
            let inc = (rx > 0 && rs > sl.start) as usize + (ry > 0 && rs >= sl.start + WC) as usize;
            e.decision(SPLIT_CU + inc, 1);
            let mut coded = false; // IsCuChromaQpOffsetCoded
            let mut qp_coded = false; // IsCuQpDeltaCoded
            for k in 0..4 {
                if depth >= 1 {
                    coded = false;
                }
                if qp_delta_depth.is_some_and(|d| d >= 1) {
                    qp_coded = false;
                }
                let c = cu(rs, k);
                e.decision(CU_TRANSQUANT_BYPASS, c.bypass as u32);
                e.decision(PART_MODE, 1); // 2Nx2N
                e.terminate(0); // pcm_flag
                e.decision(PREV_INTRA_LUMA, 1);
                e.bypass(0); // mpm_idx 0
                e.decision(INTRA_CHROMA, 0); // DM
                // transform_tree(): split_transform_flag, the chroma cbfs (4:2:2: upper and lower
                // block), then each transform unit
                assert!(!c.split || fmt.split_tu, "split transform trees need CqpFormat::split_tu");
                if fmt.split_tu {
                    e.decision(SPLIT_TRANSFORM + 2, c.split as u32);
                }
                let cbf = [c.cbf_c && !(fmt.c422 && c.lower_only), c.cbf_c && fmt.c422];
                for _ in 0..2 {
                    e.decision(CBF_CHROMA, cbf[0] as u32);
                    if fmt.c422 {
                        e.decision(CBF_CHROMA, cbf[1] as u32);
                    }
                }
                let any_c = cbf[0] || cbf[1];
                let leaves = if c.split { 4 } else { 1 };
                for b in 0..leaves {
                    let luma = c.split && c.luma & (1 << b) != 0;
                    e.decision(CBF_LUMA + !c.split as usize, luma as u32);
                    // (in a split tree every 4x4 block carries the parent's chroma cbfs)
                    if (luma || any_c) && qp_delta_depth.is_some() && !qp_coded {
                        // cu_qp_delta_abs: prefix TU (cMax 5, ctxInc 0, 1, 1, 1, 1), then the sign
                        let a = c.qp_delta.unsigned_abs() as usize;
                        assert!(a < 5, "no suffix written");
                        for i in 0..=a {
                            e.decision(CU_QP_DELTA_ABS + (i > 0) as usize, (i < a) as u32);
                        }
                        if a > 0 {
                            e.bypass((c.qp_delta < 0) as u32);
                        }
                        qp_coded = true;
                    }
                    if any_c && sl.cu_enabled == Some(true) && !c.bypass && !coded {
                        e.decision(CU_CHROMA_QP_OFFSET_FLAG, c.flag as u32);
                        coded = true;
                    }
                    if luma {
                        // one luma coefficient of level 1 at DC
                        e.decision(LAST_X_PREFIX, 0);
                        e.decision(LAST_Y_PREFIX, 0);
                        e.decision(GT1 + 1, 0);
                        e.bypass(c.sign);
                    }
                    if b + 1 == leaves {
                        // cb, then cr (4:2:2: upper, then lower block): one coefficient of level 1 at DC
                        for _ in 0..2 {
                            for &coded_block in &cbf[..1 + fmt.c422 as usize] {
                                if coded_block {
                                    e.decision(LAST_X_PREFIX + 15, 0);
                                    e.decision(LAST_Y_PREFIX + 15, 0);
                                    e.decision(GT1 + 16 + 1, 0);
                                    e.bypass(c.sign);
                                }
                            }
                        }
                    }
                }
            }
            e.terminate((rs + 1 == sl.start + sl.len) as u32);
        }
        e.w.align_zero();
        let data = e.w.finish();
        let mut w = BitWriter::new();
        w.write_bit(sl.start == 0);
        w.write_bit(false); // no_output_of_prior_pics_flag
        w.write_ue(0);
        if sl.start != 0 {
            w.write_bits(sl.start as u32, 5);
        }
        w.write_ue(2); // I
        w.write_se(0); // slice_qp_delta
        w.write_se(sl.slice_c.0);
        w.write_se(sl.slice_c.1);
        if let Some(enabled) = sl.cu_enabled {
            w.write_bit(enabled);
        }
        w.write_bit(true); // slice_loop_filter_across_slices_enabled_flag
        w.write_bit(true);
        w.align_zero();
        let mut rbsp = w.finish();
        rbsp.extend_from_slice(&data);
        out.extend(nal(19, &rbsp));
    }
    out
}

/// Decode on one and on several threads (the same pictures) and against ffmpeg.
fn decode_cqp(name: &str, stream: &[u8]) -> Vec<crate::hevc::decode::Picture> {
    if let Ok(d) = std::env::var("HEVC_SYNTH_DUMP") {
        std::fs::write(format!("{d}/{name}.hevc"), stream).unwrap();
    }
    let pics = decode_all(stream, 1);
    assert_eq!(pics.len(), 1, "{name}");
    let (more, _) = decode_all_cfg(stream, 4, Some(true));
    assert!(more.len() == 1 && more[0].u == pics[0].u && more[0].v == pics[0].v && more[0].y == pics[0].y, "{name}: threads");
    check_ffmpeg(name, stream, &pics);
    pics
}

fn same_picture(a: &[crate::hevc::decode::Picture], b: &[crate::hevc::decode::Picture]) -> bool {
    a[0].y == b[0].y && a[0].u == b[0].u && a[0].v == b[0].v
}

/// Chroma quantization groups of a whole CTB (four CUs) in one-CTB slices: the offset syntax is
/// read once per group, in its first CU with chroma residual that is not transquant-bypassed, and
/// holds for the rest of the group; slices may switch the offsets off (cu_chroma_qp_offset_enabled_flag
/// 0, no syntax read) or code cu_chroma_qp_offset_flag 0 (no offset).
#[test]
fn cu_chroma_qp_offsets_hold_for_the_quantization_group() {
    let entry = (12, -7);
    // per CTB: offsets off in the slice / flag 0 / flag 1; slice offsets of their own
    let mode = |r: usize| r % 3;
    let own = |r: usize| if r % 4 == 1 { (-4, 3) } else { (0, 0) };
    // CU 0 has no chroma residual; one of CUs 1 and 2 is transquant-bypassed, so the group's
    // syntax sits in CU 1 or CU 2
    let cu = |r: usize, k: usize| CqpCu {
        bypass: k == 1 + r % 2,
        cbf_c: k != 0,
        flag: mode(r) == 2,
        qp_delta: 0,
        sign: ((r + k) % 2) as u32,
        ..Default::default()
    };
    let slices = |list: bool, add_cu: bool| -> Vec<CqpSlice> {
        (0..WC * HC)
            .map(|r| {
                let (o, c) = (own(r), if add_cu && mode(r) == 2 { entry } else { (0, 0) });
                CqpSlice { start: r, len: 1, slice_c: (o.0 + c.0, o.1 + c.1), cu_enabled: list.then_some(mode(r) != 0) }
            })
            .collect()
    };
    let per_cu = decode_cqp("cqp_groups", &cqp_stream(Some((0, entry)), None, &slices(true, false), &cu));
    let per_slice = decode_cqp("cqp_groups_slice", &cqp_stream(None, None, &slices(false, true), &cu));
    let none = decode_cqp("cqp_groups_none", &cqp_stream(None, None, &slices(false, false), &cu));
    assert!(same_picture(&per_cu, &per_slice), "CU chroma QP offsets differ from the same offsets per slice");
    assert!(!same_picture(&per_cu, &none), "the offsets change the picture");
}

/// Quantization groups of one CU in a single slice: each group reads the syntax again, except in
/// CUs without chroma residual or transquant-bypassed.
#[test]
fn cu_chroma_qp_offsets_are_read_again_in_each_quantization_group() {
    let entry = (7, 9);
    let cu = |r: usize, k: usize| CqpCu {
        bypass: k == 3 && r.is_multiple_of(2),
        cbf_c: !(k == 0 && r.is_multiple_of(3)),
        flag: true,
        qp_delta: 0,
        sign: ((r * 3 + k) % 2) as u32,
        ..Default::default()
    };
    let one = |slice_c, cu_enabled| [CqpSlice { start: 0, len: WC * HC, slice_c, cu_enabled }];
    let per_cu = decode_cqp("cqp_cu_groups", &cqp_stream(Some((1, entry)), None, &one((0, 0), Some(true)), &cu));
    let per_slice = decode_cqp("cqp_cu_groups_slice", &cqp_stream(None, None, &one(entry, None), &cu));
    let none = decode_cqp("cqp_cu_groups_none", &cqp_stream(None, None, &one((0, 0), None), &cu));
    assert!(same_picture(&per_cu, &per_slice), "CU chroma QP offsets differ from the same offsets per slice");
    assert!(!same_picture(&per_cu, &none), "the offsets change the picture");
}

/// One slice whose chroma quantization groups (CTBs, then CUs) switch the offset on and off: a
/// group coding cu_chroma_qp_offset_flag 0 after one coding 1 must drop the offset, and groups
/// without chroma residual (or only transquant-bypassed residual) code nothing in between. Checked
/// against ffmpeg.
#[test]
fn cu_chroma_qp_offset_flag_alternates_within_a_slice() {
    let entry = (12, -9);
    // group g codes flag 1, 1, 0, 0, 1, 1, ... and has no chroma residual when g % 5 == 3 (so an
    // "on" group without residual comes right before an "off" one, e.g. groups 13 and 14)
    let flag = |g: usize| (g / 2).is_multiple_of(2);
    let one = [CqpSlice { start: 0, len: WC * HC, slice_c: (0, 0), cu_enabled: Some(true) }];
    for depth in [0, 1] {
        let group = move |r: usize, k: usize| if depth == 0 { r } else { r * 4 + k };
        let cu = |r: usize, k: usize| {
            let g = group(r, k);
            CqpCu { bypass: g % 7 == 4 && k == 0, cbf_c: g % 5 != 3, flag: flag(g), qp_delta: 0, sign: ((r + k) % 2) as u32, ..Default::default() }
        };
        let name = format!("cqp_alternate_{depth}");
        let on_off = decode_cqp(&name, &cqp_stream(Some((depth, entry)), None, &one, &cu));
        let off = |r: usize, k: usize| CqpCu { flag: false, ..cu(r, k) };
        let never = decode_cqp(&format!("{name}_off"), &cqp_stream(Some((depth, entry)), None, &one, &off));
        assert!(!same_picture(&on_off, &never), "{name}: the offsets change the picture");
    }
}

/// Luma QP deltas together with CU chroma QP offsets, with luma and chroma quantization groups of
/// different sizes (CTB / CU and CU / CTB): the chroma QPs follow both the delta and the offset,
/// whichever is coded last. Checked against ffmpeg.
#[test]
fn cu_chroma_qp_offsets_with_luma_qp_deltas() {
    let entry = (-8, 11);
    let one = [CqpSlice { start: 0, len: WC * HC, slice_c: (0, 0), cu_enabled: Some(true) }];
    for (qp_depth, chroma_depth) in [(0, 1), (1, 0), (1, 1)] {
        let cu = |r: usize, k: usize| CqpCu {
            bypass: (r + k) % 9 == 5,
            cbf_c: (r * 4 + k) % 6 != 2,
            flag: (r + 2 * k) % 3 != 1,
            qp_delta: ((r * 7 + k * 3) % 9) as i32 - 4,
            sign: ((r + k) % 2) as u32,
            ..Default::default()
        };
        let name = format!("cqp_qp_delta_{qp_depth}_{chroma_depth}");
        let both = decode_cqp(&name, &cqp_stream(Some((chroma_depth, entry)), Some(qp_depth), &one, &cu));
        let flat = |r: usize, k: usize| CqpCu { qp_delta: 0, ..cu(r, k) };
        let no_delta = decode_cqp(&format!("{name}_flat"), &cqp_stream(Some((chroma_depth, entry)), Some(qp_depth), &one, &flat));
        assert!(!same_picture(&both, &no_delta), "{name}: the QP deltas change the picture");
    }
}

/// Split transform trees (four 4x4 luma blocks): the offset (and QP delta) syntax is read in the
/// first 4x4 block, which carries its parent's chroma cbfs, before the chroma blocks of the fourth;
/// in 4:2:0 and 4:2:2, where some CUs code only the lower chroma block. Checked against ffmpeg.
#[test]
fn cu_chroma_qp_offsets_in_split_transform_trees() {
    let entry = (10, -6);
    let one = [CqpSlice { start: 0, len: WC * HC, slice_c: (0, 0), cu_enabled: Some(true) }];
    for c422 in [false, true] {
        let fmt = CqpFormat { c422, split_tu: true };
        let cu = |r: usize, k: usize| CqpCu {
            bypass: (r + k) % 7 == 3,
            cbf_c: (r * 4 + k) % 5 != 2,
            flag: (r + k) % 3 != 1,
            qp_delta: ((r * 5 + k) % 7) as i32 - 3,
            sign: ((r + 2 * k) % 2) as u32,
            split: !(r + k).is_multiple_of(4),
            luma: ((r * 3 + k * 5) % 16) as u8,
            lower_only: (r + k) % 2 == 1,
        };
        let name = format!("cqp_split_{}", if c422 { 422 } else { 420 });
        let on = decode_cqp(&name, &cqp_stream_fmt(fmt, Some((0, entry)), Some(1), &one, &cu));
        let off = |r: usize, k: usize| CqpCu { flag: false, ..cu(r, k) };
        let never = decode_cqp(&format!("{name}_off"), &cqp_stream_fmt(fmt, Some((0, entry)), Some(1), &one, &off));
        assert!(!same_picture(&on, &never), "{name}: the offsets change the picture");
    }
}

/// cu_chroma_qp_offset_idx (lists of several entries) has no reference stream to check it against:
/// such a PPS is refused, naming the tool, instead of risking wrong pictures.
#[test]
fn chroma_qp_offset_lists_of_several_entries_are_unsupported() {
    use crate::hevc::decode::params::Pps;
    let pps = Pps::parse(&pps_rbsp_rext(Some((0, 1, 2)), (0, 0))).expect("parses");
    let err = pps.check_supported().expect_err("refused").to_string();
    assert!(err.contains("more than one entry"), "{err}");
}

/// diff_cu_chroma_qp_offset_depth may not make chroma quantization groups smaller than the
/// minimum coding block (here 16x16 CTBs, 8x8 minimum: depth 1 at most).
#[test]
fn chroma_qp_offset_depth_is_checked_against_the_sps() {
    let cu = |_: usize, _: usize| CqpCu { bypass: false, cbf_c: true, flag: true, qp_delta: 0, sign: 0, ..Default::default() };
    let slices = [CqpSlice { start: 0, len: WC * HC, slice_c: (0, 0), cu_enabled: Some(true) }];
    let stream = cqp_stream(Some((2, (1, 1))), None, &slices, &cu);
    let mut dec = Decoder::with_threads(1);
    let err = match dec.decode(&stream, 0) {
        Err(e) => Some(e),
        Ok(_) => dec.take_error(),
    };
    let err = err.expect("refused").to_string();
    assert!(err.contains("diff_cu_chroma_qp_offset_depth"), "{err}");
}
