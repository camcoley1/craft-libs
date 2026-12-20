//! Bit-exactness against ffmpeg's decoder on libx264-generated fixtures (skipped when ffmpeg is absent).

use super::common;

macro_rules! fixture_tests {
    ($($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                match common::check_fixture(stringify!($name)) {
                    Ok(true) => {}
                    Ok(false) => eprintln!("skipped {}", stringify!($name)),
                    Err(e) => panic!("{e}"),
                }
            }
        )*
    };
}

fixture_tests!(
    intra_cavlc,
    intra_cavlc_noise,
    intra_cavlc_8x8,
    intra_cavlc_cqm,
    p_cavlc_nodeblock,
    baseline_qcif,
    baseline_cif_noise,
    cavlc_b,
    cavlc_b_temporal,
    cavlc_weightp,
    slices4_cavlc,
    qp1_cavlc,
    main_cabac_b,
    high_720p,
    high_1080p,
    crop_1918x1078,
    bpyramid,
    weightp2,
    weightb,
    direct_temporal,
    direct_spatial,
    ref4,
    no_deblock,
    deblock_m2_2,
    cqm_jvt,
    slices4,
    keyint10,
    open_gop,
    constrained_intra,
    no8x8dct,
    qp50,
    qp1,
    vt_high,
    vt_main,
    vt_baseline,
    vt_high_1080p,
);

macro_rules! wide_fixture_tests {
    ($($name:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                match common::check_wide_fixture(stringify!($name)) {
                    Ok(true) => {}
                    Ok(false) => eprintln!("skipped {}", stringify!($name)),
                    Err(e) => panic!("{e}"),
                }
            }
        )*
    };
}

// High 4:2:2 (8 and 10 bits) and High 10, through `Decoder::decode_pictures`
wide_fixture_tests!(
    high422_intra_cavlc,
    high422_intra_cqm,
    high422_bpyramid,
    high422_10_bpyramid,
    high422_10_cavlc_temporal,
    high422_10_weightp,
    high422_10_slices_deblock,
    high422_10_qp_low_cavlc,
    high422_10_qp_high,
    high422_10_crop_350x285,
    high10_bpyramid,
);

/// `Decoder::decode` returns 8-bit 4:2:0 pictures only: a 4:2:2 or 10-bit stream fails there as
/// unsupported, naming `decode_pictures`, while `decode_pictures` decodes it.
#[test]
fn decode_refuses_what_only_decode_pictures_returns() {
    for name in ["high422_intra_cavlc", "high10_bpyramid"] {
        let (f, pix_fmt) = common::wide_fixture(name);
        let Some((h264, _)) = common::ensure_as(f, pix_fmt) else {
            eprintln!("skipped {name}");
            continue;
        };
        let data = std::fs::read(&h264).unwrap();
        let mut dec = craft_video::h264::decode::Decoder::with_threads(1);
        match dec.decode(&data, 0) {
            Err(e @ craft_video::h264::decode::Error::Unsupported(_)) => assert!(e.to_string().contains("decode_pictures"), "{name}: {e}"),
            other => panic!("{name}: {:?}", other.map(|p| p.len())),
        }
        assert!(dec.flush().is_empty(), "{name}");
        let mut dec = craft_video::h264::decode::Decoder::with_threads(1);
        let n = dec.decode_pictures(&data, 0).unwrap().len() + dec.flush_pictures().len();
        assert_eq!(n, f.frames as usize, "{name}");
    }
}

/// `decode_pictures` returns 8-bit 4:2:0 streams as `Plane::U8` pictures equal to what `decode`
/// returns.
#[test]
fn decode_pictures_of_8_bit_420_matches_decode() {
    for name in ["main_cabac_b", "crop_1918x1078"] {
        let f = common::fixture(name);
        let Some((h264, yuv)) = common::ensure(f) else {
            eprintln!("skipped {name}");
            continue;
        };
        let reference = std::fs::read(&yuv).unwrap();
        let pics = common::decode_file_pictures(&h264, 3).unwrap_or_else(|(au, e, _)| panic!("{name}: error at {au}: {e}"));
        assert!(pics.iter().all(|p| p.y.as_u8().is_some() && p.u.as_u8().is_some() && p.v.as_u8().is_some()), "{name}: 8-bit planes");
        common::compare_pictures(&pics, &reference, f.width as usize, f.height as usize, "yuv420p").unwrap_or_else(|e| panic!("{name}: {e}"));
        let legacy = common::decode_file_threads(&h264, 3).unwrap_or_else(|(au, e, _)| panic!("{name}: error at {au}: {e}"));
        assert_eq!(legacy.len(), pics.len(), "{name}");
        for (a, b) in legacy.iter().zip(&pics) {
            assert_eq!((a.pts, a.poc, a.key, a.y_stride, a.uv_stride), (b.pts, b.poc, b.key, b.y_stride, b.uv_stride), "{name}");
            assert_eq!(Some(&a.y[..]), b.y.as_u8(), "{name}: luma of pts {}", a.pts);
            assert_eq!(Some(&a.u[..]), b.u.as_u8(), "{name}: cb of pts {}", a.pts);
            assert_eq!(Some(&a.v[..]), b.v.as_u8(), "{name}: cr of pts {}", a.pts);
        }
    }
}

/// Draft mode (reduced-resolution playback) skips deblocking of non-reference pictures only:
/// every other picture stays bit-exact with ffmpeg, single- and frame-threaded, the skipped ones
/// are flagged, and they are the only ones that differ.
#[test]
fn draft_mode_changes_only_flagged_non_reference_pictures() {
    let mut checked = 0;
    for name in ["main_cabac_b", "bpyramid", "cavlc_b", "direct_temporal", "weightb"] {
        let f = common::fixture(name);
        let Some((h264, yuv)) = common::ensure(f) else {
            eprintln!("skipped {name}");
            continue;
        };
        let reference = std::fs::read(&yuv).unwrap();
        let (w, h) = (f.width as usize, f.height as usize);
        let fsize = w * h + 2 * w.div_ceil(2) * h.div_ceil(2);
        for threads in [1, 0] {
            let pics = common::decode_file_opts(&h264, threads, true).unwrap_or_else(|(au, e, _)| panic!("{name}: error at {au}: {e}"));
            common::check_pts(&pics).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(pics.len() * fsize, reference.len(), "{name}: picture count");
            let (mut draft, mut changed) = (0, 0);
            for (i, p) in pics.iter().enumerate() {
                let r = &reference[i * fsize..(i + 1) * fsize];
                let same = p.y == r[..w * h] && [&p.u[..], &p.v[..]].concat() == r[w * h..];
                if p.draft {
                    draft += 1;
                    changed += !same as usize;
                } else {
                    assert!(same, "{name} (threads {threads}): picture {i} (not draft) differs from the reference");
                }
            }
            assert!(draft > 0, "{name}: has non-reference pictures");
            if name != "no_deblock" {
                assert!(changed > 0, "{name}: skipping deblocking changes some draft picture");
            }
            checked += 1;
        }
    }
    if checked == 0 {
        eprintln!("skipped: no fixtures");
    }
}

/// Print which coding tools each fixture exercises (run with `-- --ignored --nocapture`).
#[test]
#[ignore]
fn coverage_report() {
    for f in common::FIXTURES {
        let Some((h264, _)) = common::ensure(f) else { return };
        let data = std::fs::read(h264).unwrap();
        let mut dec = craft_video::h264::decode::Decoder::new();
        for au in common::split_access_units(&data) {
            dec.decode(au, 0).unwrap();
        }
        dec.flush();
        let s = dec.stats();
        println!(
            "{:<20} pics {:>3} cavlc/cabac {:>3}/{:<3} I/P/B {:>3}/{:>3}/{:>3} i4 {:>6} i8 {:>6} i16 {:>6} pcm {:>4} pskip {:>6} bskip {:>6} bdirect {:>5} inter {:>6} t8 {:>6} mmco {:>3} lt {} gaps {} wp {} tdirect {}",
            f.name,
            s.pictures,
            s.slices_cavlc,
            s.slices_cabac,
            s.slices_i,
            s.slices_p,
            s.slices_b,
            s.mb_i4x4,
            s.mb_i8x8,
            s.mb_i16x16,
            s.mb_pcm,
            s.mb_p_skip,
            s.mb_b_skip,
            s.mb_b_direct16x16,
            s.mb_inter,
            s.mb_inter_8x8_transform,
            s.mmco_ops,
            s.long_term_marks,
            s.frame_num_gaps,
            s.weighted_slices,
            s.temporal_direct_slices
        );
    }
}

/// Pre-generate every fixture and its reference decode .
#[test]
#[ignore]
fn generate_fixtures() {
    let dir = common::fixtures_dir();
    let all = common::FIXTURES.iter().map(|f| (f, "yuv420p")).chain(common::WIDE_FIXTURES.iter().map(|(f, p)| (f, *p)));
    for (f, pix_fmt) in all {
        let outs = [dir.join(format!("{}.h264", f.name)), dir.join(format!("{}.yuv", f.name))];
        craft_media_testkit::generate_and_report(&format!("h264/{}", f.name), &outs, || common::ensure_as(f, pix_fmt));
    }
}

/// Concurrent consumers must publish one complete fixture without replacing an open file.
#[test]
fn concurrent_fixture_publication_is_safe() {
    if craft_media_testkit::ffmpeg_or_skip("concurrent_fixture_publication").is_none() {
        return;
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let name = Box::leak(format!("concurrent_fixture_{}_{stamp}", std::process::id()).into_boxed_str());
    let fixture = common::Fixture {
        name,
        source: "testsrc2",
        width: 64,
        height: 48,
        frames: 2,
        filter: "",
        args: &["-preset", "ultrafast", "-x264-params", "keyint=1"],
    };
    let open_published = |path: &std::path::Path| {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Like the external decoder, allow reads but deny replacement while open.
            options.share_mode(1);
        }
        options.open(path).unwrap()
    };
    let start = std::sync::Barrier::new(4);
    let results = std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    let paths = common::ensure(&fixture).expect("software fixture must generate");
                    // Keep both published files open until every producer has finished.
                    let files = (open_published(&paths.0), open_published(&paths.1));
                    (paths, files)
                })
            })
            .collect();
        jobs.into_iter().map(|j| j.join().expect("fixture producer panicked")).collect::<Vec<_>>()
    });
    let paths = results[0].0.clone();
    for (got, _) in &results {
        assert_eq!(got, &paths);
    }
    assert!(!std::fs::read(&paths.0).unwrap().is_empty());
    assert_eq!(std::fs::metadata(&paths.1).unwrap().len(), 2 * (64 * 48 + 2 * 32 * 24));
    drop(results);
    std::fs::remove_file(paths.0).unwrap();
    std::fs::remove_file(paths.1).unwrap();
}

/// JVT professional / FRExt conformance bitstreams (High 10 Intra, High 4:2:2 and High 4:2:2 Intra;
/// ITU-T, not in the repository): with `CRAFT_H264_JVT_DIR` set to a folder holding them (any
/// layout), every listed stream must be present; the progressive ones decode (single- and
/// multi-threaded) to their pinned reconstruction MD5, and the interlaced ones are refused with
/// `Error::Unsupported`. Skipped without the variable.
///
/// Oracle: the JVT suites ship no reconstruction checksums. Six streams (Hi422FR10-15) ship the
/// reconstructed YUV itself, and their MD5s are of that file; the others are the MD5s of ffmpeg 8.1
/// `-f rawvideo` output, which also reproduces the six shipped reconstructions bit for bit.
#[test]
fn jvt_conformance_streams() {
    use crate::conformance_suite::{files_under, find, md5_hex};
    let Some(dir) = std::env::var_os("CRAFT_H264_JVT_DIR").filter(|d| !d.is_empty()) else {
        eprintln!("skipped: CRAFT_H264_JVT_DIR not set");
        return;
    };
    // (stream name, Some(MD5 of the reconstructed YUV) = decoded exactly, None = refused)
    let expected: &[(&str, Option<&str>)] = &[
        ("PPH10I1_Panasonic_A", Some("074c5b47578cb72bef0db3930f00303f")),
        ("PPH10I2_Panasonic_A", Some("8e82308fe0f3b9a8fdacf8af038ca135")),
        ("PPH10I3_Panasonic_A", Some("9fc6af89080ffbf9a5cd181696dbbdd2")),
        ("PPH10I4_Panasonic_A", None),
        ("Hi422FR1_SONY_A", Some("e9828a1e3fdc1e3c1760e736ced80211")),
        ("Hi422FR2_SONY_A", Some("8da5d0e6233dfe33b251d32b68a775de")),
        ("Hi422FR3_SONY_A", Some("58516c013ae18d56abac50e80b9c7d39")),
        ("Hi422FR4_SONY_A", Some("7faa9c7c38da168dff60eaf9528c9544")),
        ("Hi422FR6_SONY_A", Some("9681ee446d3f9247553ad2b7ed34f562")),
        ("Hi422FR7_SONY_A", Some("6c044824f67d9b06b26fa1e2bb9c7946")),
        ("Hi422FR8_SONY_A", Some("facb28dec0ad67a1786a8e5d6735c77f")),
        ("Hi422FR9_SONY_A", Some("80039bfe8c1d434d27743a3538bfb209")),
        ("Hi422FR10_SONY_B", Some("b32b7847f791ce22bad747cff08ce398")),
        ("Hi422FR11_SONY_B", Some("f50fb1a31adf9985b864b959d890922b")),
        ("Hi422FR12_SONY_B", Some("513afd34c94411f91dfecf2dd1880323")),
        ("Hi422FR13_SONY_B", Some("412bad3d2624a83428571d1c7a6d6f92")),
        ("Hi422FR14_SONY_B", Some("43913b65400b8af68f65aa2520666030")),
        ("Hi422FR15_SONY_B", Some("234509d38715eeed66b55fa8f03074f8")),
        ("Hi422FREXT16_SONY_A", None),
        ("PPH422I1_Panasonic_A", Some("1ac8535dd650c138d590951f7914b27d")),
        ("PPH422I2_Panasonic_A", Some("fd1d90779487e37e117e6b1470de0883")),
        ("PPH422I3_Panasonic_A", Some("19006fed447cd2017e028beb91ebf0e2")),
        ("PPH422I4_Panasonic_A", None),
    ];
    let files = files_under(std::path::Path::new(&dir));
    let exts = ["264", "jsv"];
    let missing: Vec<&str> = expected.iter().filter(|(name, _)| find(&files, name, &exts).is_none()).map(|(name, _)| *name).collect();
    assert!(missing.is_empty(), "JVT conformance streams missing from CRAFT_H264_JVT_DIR: {missing:?}");
    for &(name, want) in expected {
        let Some(path) = find(&files, name, &exts) else { continue };
        let Some(md5) = want else {
            let err = common::decode_file_pictures(path, 1).err().map(|(_, e, _)| e);
            assert!(matches!(err, Some(craft_video::h264::decode::Error::Unsupported(_))), "{name}: expected an unsupported error, got {err:?}");
            continue;
        };
        for threads in [1, 0] {
            let pics = common::decode_file_pictures(path, threads).unwrap_or_else(|(au, e, _)| panic!("{name}: error at {au}: {e}"));
            let bytes: Vec<u8> = pics.iter().flat_map(|p| [&p.y, &p.u, &p.v].into_iter().flat_map(|pl| pl.to_le_bytes())).collect();
            assert_eq!(md5_hex(&bytes), md5, "{name} (threads {threads}): reconstruction MD5");
        }
    }
}
