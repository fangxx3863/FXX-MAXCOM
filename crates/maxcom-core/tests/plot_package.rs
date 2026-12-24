//! 分包模式：一行 = 一整组样本（FFT 谱线、ADC 采样块…），整组替换一个通道。

mod plot_util;

use maxcom_core::plot::PlotEvent;
use plot_util::*;

type Packages = Vec<(usize, Vec<f64>)>;

fn packages(events: Vec<PlotEvent>) -> Packages {
    events
        .into_iter()
        .map(|e| match e {
            PlotEvent::Package { channel, data } => (channel, data),
            e => panic!("分包模式不该出逐点事件 {e:?}"),
        })
        .collect()
}

fn run(p: &mut Parser, text: &str) -> Packages {
    packages(feed(p.as_mut(), text.as_bytes()))
}

#[test]
fn array_notations() {
    let want = vec![1.0, 2.5, -3.0];
    for line in [
        "1,2.5,-3",
        "1, 2.5, -3",
        "1 2.5 -3",
        "1\t2.5\t-3",
        "1;2.5;-3",
        "1|2.5|-3",
        "1，2.5，-3",
        "1,2.5,-3,",
        "1,2.5,-3, ",
        "1 2.5 -3 ",
        "[1,2.5,-3]",
        "[1;2.5;-3]",
        "[1 2.5 -3]",
        "{1, 2.5, -3}",
        "(1,2.5,-3)",
        "  1,2.5,-3",
        "$1,2.5,-3;",
        "[12:34:56.789] 1,2.5,-3",
        "3 [1,2.5,-3]",
        "17: 1,2.5,-3",
        "0x1,2.5,-3",
    ] {
        for d in ["", ",", ";", " "] {
            let mut p = package(d, 0);
            let got = run(&mut p, &format!("{line}\r\n"));
            assert_eq!(got, [(0, want.clone())], "{line:?} 分隔符 {d:?}");
            assert_eq!(p.error_count(), 0);
            assert_eq!(p.channels(), vec![info("", "")]);
        }
    }
}

#[test]
fn named_arrays() {
    for (line, name, unit) in [
        ("FFT:1,2,3", "FFT", ""),
        ("FFT: 1 2 3", "FFT", ""),
        ("FFT = [1, 2, 3]", "FFT", ""),
        ("adc1=[1,2,3]", "adc1", ""),
        ("fft,1,2,3", "fft", ""),
        ("fft 1 2 3", "fft", ""),
        ("ch 1: 1,2,3", "ch 1", ""),
        ("FFT(dB): 1,2,3", "FFT", "dB"),
        ("mag: 1, 2, 3 dB", "mag", "dB"),
        ("频谱：1，2，3", "频谱", ""),
        (">fft:1,2,3", "fft", ""),
        (">fft:0:1;1:2;2:3§dB|g", "fft", "dB"),
        ("[M1] cur: 1,2,3", "M1.cur", ""),
        ("I (320) dsp: FFT: 1,2,3", "FFT", ""),
        // 没有别的名字时，日志标签就是名字
        ("I (320) dsp: 1,2,3", "dsp", ""),
        (r#"{"fft":[1,2,3]}"#, "fft", ""),
        (r#"{"fs":1000,"fft":[1,2,3],"ok":true}"#, "fft", ""),
        ("fs=1000 fft=[1,2,3]", "fft", ""),
        ("len:3 data:1,2,3", "data", ""),
    ] {
        let mut p = package("", 0);
        let got = run(&mut p, &format!("{line}\n"));
        assert_eq!(got, [(0, vec![1.0, 2.0, 3.0])], "{line:?}");
        assert_eq!(p.channels(), vec![info(name, unit)], "{line:?}");
    }
}

#[test]
fn interleaved_named_arrays_keep_their_channels() {
    let mut p = package("", 0);
    let text = "adc1=[1,2,3]\nadc2=[4,5]\nadc2=[6,7,8,9]\nadc1=[10,11]\n";
    assert_eq!(
        run(&mut p, text),
        [
            (0, vec![1.0, 2.0, 3.0]),
            (1, vec![4.0, 5.0]),
            (1, vec![6.0, 7.0, 8.0, 9.0]),
            (0, vec![10.0, 11.0]),
        ]
    );
    let mut p = package("", 0);
    let got = run(&mut p, "a=[1,2] b=[3,4]\n{\"b\":[5,6],\"a\":[7,8]}\n");
    assert_eq!(
        got,
        [
            (0, vec![1.0, 2.0]),
            (1, vec![3.0, 4.0]),
            (1, vec![5.0, 6.0]),
            (0, vec![7.0, 8.0]),
        ]
    );
}

#[test]
fn unnamed_arrays_rotate_across_feeds() {
    let mut p = package(",", 3);
    let mut got = Vec::new();
    for i in 0..7 {
        for chunk in format!("{i},{i}\n").as_bytes().chunks(2) {
            got.extend(packages(feed(p.as_mut(), chunk)));
        }
    }
    let order: Vec<_> = got.iter().map(|(c, d)| (*c, d[0])).collect();
    assert_eq!(
        order,
        [
            (0, 0.0),
            (1, 1.0),
            (2, 2.0),
            (0, 3.0),
            (1, 4.0),
            (2, 5.0),
            (0, 6.0)
        ]
    );
    assert_eq!(p.channels().len(), 3);
    // 重连后从第一个通道重新开始
    p.resync();
    assert_eq!(run(&mut p, "9,9\n")[0].0, 0);
}

/// 坏组整组丢弃，但占掉它的轮次；文本与单个数字不占
#[test]
fn a_dropped_package_does_not_shift_the_rotation() {
    for (bad, errors, next) in [
        ("1,x,3", 1, 0),
        ("1,,3", 1, 0),
        ("[1,2,3", 1, 0),
        ("1,2,3]", 1, 0),
        ("1,2,abc", 1, 0),
        ("1,2,3-", 1, 0),
        ("System init OK", 0, 1),
        ("1024", 0, 1),
        ("temp: 25", 0, 1),
        ("100 samples, 5 dropped, 3 ms", 0, 1),
        ("5,=6,7", 1, 0),
        ("5,{6,7", 1, 0),
        ("adc = {\n 1, 2, 3,\n 4, 5, 6,\n};", 1, 1),
        ("Received 128 bytes from 0x20001000", 0, 1),
        ("FFT:1,x,3", 1, 1),
        (r#"{"fft":[1,"x",3]}"#, 1, 1),
        (r#"{"fft":[1,2"#, 1, 1),
    ] {
        let mut p = package("", 2);
        run(&mut p, "1,2\n");
        assert!(run(&mut p, &format!("{bad}\n")).is_empty(), "{bad:?}");
        assert_eq!(p.error_count(), errors, "{bad:?}");
        assert_eq!(run(&mut p, "5,6\n"), [(next, vec![5.0, 6.0])], "{bad:?}");
    }
}

#[test]
fn gaps_are_kept_in_place() {
    for line in [
        "1,nan,3",
        "[1,null,3]",
        r#"{"a":[1,null,3]}"#,
        "a: 1 -nan 3",
    ] {
        let mut p = package("", 0);
        let got = run(&mut p, &format!("{line}\n"));
        assert!(same(&got[0].1, &[1.0, f64::NAN, 3.0]), "{line}: {got:?}");
    }
}

#[test]
fn units_inside_an_array_share_one_scale() {
    let mut p = package("", 0);
    let got = run(&mut p, "1.2V,900mV,1.5V\n");
    assert!(same(&got[0].1, &[1.2, 0.9, 1.5]), "{got:?}");
    assert_eq!(p.channels()[0].unit, "V");
}

#[test]
fn length_may_change_between_packages() {
    let mut p = package("", 0);
    for n in [256usize, 1024, 2, 4096, 512] {
        let got = run(&mut p, &format!("{}\n", join(0..n, ",")));
        assert_eq!(got[0].1.len(), n);
        assert_eq!(got[0].1[n - 1], (n - 1) as f64);
    }
}

fn spectrum(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| ((i as f64 * 0.37).sin() * 1e5).round() / 1000.0)
        .collect()
}

#[test]
fn large_packages_in_arbitrary_chunks() {
    for (n, max) in [(256, 7), (1024, 64), (16384, 1000), (65536, 4096)] {
        let want = spectrum(n);
        let text = format!(
            "FFT: {}\n[{}]\nfft2={}\n",
            join(want.iter(), ","),
            join(want.iter(), ", "),
            join(want.iter(), " ")
        );
        let mut p = package("", 0);
        let mut rng = Rng::new(n as u64);
        let mut rest = text.as_bytes();
        let mut got = Vec::new();
        while !rest.is_empty() {
            let (a, b) = rest.split_at((1 + rng.below(max)).min(rest.len()));
            got.extend(packages(feed(p.as_mut(), a)));
            rest = b;
        }
        assert_eq!(names(p.as_ref()), ["FFT", "", "fft2"]);
        let want: Packages = (0..3).map(|c| (c, want.clone())).collect();
        assert!(got == want, "{n} 点");
        assert_eq!(p.error_count(), 0);
    }
}

#[test]
fn chunking_invariance_at_every_split() {
    let text =
        "FFT(dB): 1,2.5,-3e2\n频谱：[1，2，3]\n4,5,x\n[1 2 3]\n>a:1:2;2:3§V\n{\"b\":[1,2]}\n1,2";
    assert_chunking_invariant("分包", || package("", 2), text.as_bytes());
}

#[test]
fn point_and_line_limits() {
    let mut p = package("", 2);
    assert!(run(&mut p, &format!("{}\n", join(0..65537, ","))).is_empty());
    assert_eq!(reason(p.as_ref()).as_deref(), Some("too_many_points"));
    assert_eq!(p.error_count(), 1);
    assert_eq!(run(&mut p, "1,2\n"), [(1, vec![1.0, 2.0])], "占掉一个轮次");

    // 超长行丢到换行为止，不会切成几组
    let junk = "1.000000,".repeat(300_000);
    for chunk in junk.as_bytes().chunks(65536) {
        assert!(feed(p.as_mut(), chunk).is_empty());
    }
    assert_eq!(run(&mut p, "7,8\n3,4\n"), [(1, vec![3.0, 4.0])]);
    assert_eq!(p.error_count(), 2);
}

#[test]
fn feed_still_emits_the_whole_array_as_a_frame() {
    let mut p = package("", 0);
    let mut frames = Vec::new();
    p.feed(b"FFT: 1,2,3\n4,5\n", &mut |f| frames.push(f));
    assert_eq!(frames, [vec![1.0, 2.0, 3.0], vec![4.0, 5.0]]);
}

#[test]
fn preview_reasons() {
    let many = join(0..65537, ",");
    for (line, code) in [
        ("1,2,3", None),
        ("temp: 25", Some("not_array")),
        ("hello", Some("not_array")),
        ("1,,3", Some("bad_element")),
        (many.as_str(), Some("too_many_points")),
    ] {
        let mut p = package("", 0);
        run(&mut p, &format!("{line}\n"));
        let v = p.preview().unwrap();
        assert_eq!(v.reason.as_deref(), code, "{line:.20}");
        assert_eq!(v.accepted, code.is_none());
        assert!(v.fields.len() <= 16);
    }
    let mut p = package("", 0);
    run(&mut p, "FFT: 1,2 dB\n");
    let v = p.preview().unwrap();
    assert_eq!(v.fields[1].name, "FFT[1]");
    assert_eq!(v.fields[1].value, Some(2.0));
}
