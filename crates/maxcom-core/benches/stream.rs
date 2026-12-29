//! 8N1 下每 10 ms 的有效载荷。复用解析状态，不把造数、IO 或等待时间算进热路径。
use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use maxcom_core::{
    colorize::ColorizeEngine,
    filter::{FilterEngine, FilterRule},
    framing::TimestampManager,
    plot::{
        analysis::{spectrum, Fft, Window},
        ascii::{AsciiConfig, AsciiParser},
        parser::FrameParser,
    },
};
use std::hint::black_box;
use std::time::Duration;

const LINE_BYTES: usize = 50;

fn lines(text: &str, count: usize) -> String {
    let line = format!("{text:<48}\r\n");
    assert_eq!(line.len(), LINE_BYTES);
    line.repeat(count)
}

fn stream(c: &mut Criterion) {
    let color = ColorizeEngine::new(true);
    let mut filter = FilterEngine::new();
    for (pattern, action) in [("DEBUG|TRACE", "hide"), (r"temp=\d+", "show")] {
        filter.add_rule(&FilterRule {
            name: pattern.into(),
            pattern: pattern.into(),
            action: action.into(),
            enabled: true,
        });
    }
    let mut group = c.benchmark_group("stream");
    for (mbps, count) in [(1, 20), (5, 100)] {
        let log = lines("[INFO] motor temp=28.5 rpm=3200 iq=-0.18", count);
        let id = |name| BenchmarkId::new(name, mbps);
        group.throughput(Throughput::BytesDecimal(log.len() as u64));
        group.bench_function(id("framing"), |b| {
            let mut manager = TimestampManager::new(8, true);
            let mut now = 0;
            b.iter(|| {
                now += 10;
                manager.feed_at(black_box(log.as_bytes()), now)
            });
        });
        group.bench_function(id("colorize"), |b| {
            b.iter(|| {
                for line in black_box(&log).lines() {
                    black_box(color.process_line(line));
                }
            });
        });
        group.bench_function(id("filter"), |b| {
            b.iter(|| {
                for line in black_box(&log).lines() {
                    black_box(filter.should_show(line));
                }
            });
        });
        for (mode, delimiter, data) in [
            ("ascii", "auto", "12.75,3.50,-22.9,40.1,12.7,3.02,2.02,1.9"),
            ("decimal", ";", "12,75;3,50;-22,9;40,1;12,7;3,02;2,02;1,9"),
        ] {
            let block = lines(data, count);
            group.bench_function(id(mode), |b| {
                let mut parser = AsciiParser::new(AsciiConfig {
                    delimiter: delimiter.into(),
                    channel_count: 8,
                    ..Default::default()
                });
                let mut rows = 0;
                parser.feed(block.as_bytes(), &mut |values| {
                    assert_eq!(values, [12.75, 3.5, -22.9, 40.1, 12.7, 3.02, 2.02, 1.9]);
                    rows += 1;
                });
                assert_eq!(rows, count);
                b.iter(|| {
                    parser.feed(black_box(block.as_bytes()), &mut |row| {
                        black_box(row);
                    })
                });
            });
        }
    }
    group.finish();
}

fn fft(c: &mut Criterion) {
    let mut group = c.benchmark_group("fft");
    let signal: Vec<_> = (0..1024)
        .map(|i| (std::f64::consts::TAU * 37.0 * i as f64 / 1024.).sin())
        .collect();
    let options = Fft {
        window: Window::Hann,
        db: false,
        rate: 1024.,
    };
    assert_eq!(spectrum(&signal, options).unwrap().1.unwrap().bin, 37);
    group.throughput(Throughput::BytesDecimal(
        std::mem::size_of_val(signal.as_slice()) as u64,
    ));
    group.bench_function("hann1024", |b| {
        b.iter(|| spectrum(black_box(&signal), options).unwrap())
    });
    group.finish();
}

criterion_group! {
    name=benches;
    config=Criterion::default().warm_up_time(Duration::from_millis(800)).measurement_time(Duration::from_secs(2)).sample_size(50);
    targets=stream,fft
}
criterion_main!(benches);
