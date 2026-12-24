//! 盲测里不适合写成「程序 + 真值」的发现：列数变化、残缺字节、手选分隔符。
mod plot_util;

use plot_util::*;

const GAP: f64 = f64::NAN;

/// 第 i 行怎么打印、应当画出哪几点；`None` = 这一行没有数据
type Make = fn(usize) -> (String, Option<Vec<f64>>);

struct Finding {
    title: &'static str,
    delimiter: &'static str,
    lines: usize,
    channels: &'static str,
    make: Make,
}

const STREAM: Finding = Finding {
    title: "",
    delimiter: "",
    lines: 60,
    channels: "",
    make: |_| (String::new(), None),
};

const FINDINGS: &[Finding] = &[
    Finding {
        title: "带符号的电源轨名字，读数按宽度补了空格",
        channels: "app.+5V<V>",
        make: |i| {
            let v = i as f64 / 2.0;
            (format!("app: +5V={v:5.1}V"), Some(vec![v]))
        },
        ..STREAM
    },
    Finding {
        title: "读数与单位都粘在名字上，后面另有一个名字",
        channels: "Temp<C>|Hum<%>",
        make: |i| {
            let (t, h) = (i as f64 * 1.5 + 0.1, 40.5 + i as f64);
            (format!("Temp{t:.1}C Hum {h}%"), Some(vec![t, h]))
        },
        ..STREAM
    },
    Finding {
        title: "手选分号时逗号是小数点",
        delimiter: ";",
        channels: "Zeit|Temp|Druck",
        make: |i| match i {
            0 => ("Zeit;Temp;Druck".into(), None),
            _ => (
                format!("{i};{},53;-1013,{}", 20 + i, i % 10),
                Some(vec![
                    i as f64,
                    20.53 + i as f64,
                    -1013.0 - (i % 10) as f64 / 10.0,
                ]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "制表符表格第一行就有空格子",
        channels: "ms|temp|hum",
        make: |i| match i {
            0 => ("ms\ttemp\thum".into(), None),
            1 => ("10\t\t61.5".into(), Some(vec![10.0, GAP, 61.5])),
            _ => (
                format!("{i}\t{i}.5\t62"),
                Some(vec![i as f64, i as f64 + 0.5, 62.0]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "表头后面的第一行缺了一截",
        channels: "t|a|b",
        make: |i| match i {
            0 => ("t,a,b".into(), None),
            _ => (
                format!("{i},{i}.5,2{i}"),
                Some(vec![
                    i as f64,
                    i as f64 + 0.5,
                    format!("2{i}").parse().unwrap(),
                ]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "最后一列通常是空的",
        channels: "||",
        lines: 300,
        make: |i| match i % 7 {
            // 头一次出现的最后一格不画，第二次起才加一列
            5 if i == 5 => ("5,105,905".into(), Some(vec![5.0, 105.0, GAP])),
            5 => (
                format!("{i},{},{}", i + 100, i + 900),
                Some(vec![i as f64, i as f64 + 100.0, i as f64 + 900.0]),
            ),
            _ => (
                format!("{i},{},", i + 100),
                Some(vec![i as f64, i as f64 + 100.0, GAP]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "带标签的行，第一格偶尔是错误",
        channels: "||",
        lines: 300,
        make: |i| match i % 5 {
            0 => (
                format!("TEMP,ERR,{},900", i + 500),
                Some(vec![GAP, i as f64 + 500.0, 900.0]),
            ),
            _ => (
                format!("TEMP,{i},{},900", i + 500),
                Some(vec![i as f64, i as f64 + 500.0, 900.0]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "错误码不是读数",
        channels: "T1|T2|T3",
        make: |i| match i % 5 {
            4 => (
                format!("T1={i}, T2=ERR(-3), T3=40"),
                Some(vec![i as f64, GAP, 40.0]),
            ),
            _ => (
                format!("T1={i}, T2=3{i}, T3=40"),
                Some(vec![i as f64, format!("3{i}").parse().unwrap(), 40.0]),
            ),
        },
        ..STREAM
    },
    Finding {
        title: "丢了几个字节粘上来的字母不成为单位",
        channels: "spd|vbus",
        lines: 300,
        make: |i| {
            let point = Some(vec![i as f64, 20.0]);
            match i {
                200 => (format!("spd={i} vbus=20UN]"), point),
                _ => (format!("spd={i} vbus=20 [RUN]"), point),
            }
        },
        ..STREAM
    },
    Finding {
        title: "光标定位码隔开两个数",
        channels: "Speed[0]|Speed[1]<A>",
        make: |i| {
            (
                format!("Speed: {i}\x1b[20G0.5 A"),
                Some(vec![i as f64, 0.5]),
            )
        },
        ..STREAM
    },
    Finding {
        title: "没写 0x 的十六进制列不当指数",
        channels: "t|temp",
        make: |i| match i {
            0 => ("t,stat,temp".into(), None),
            _ => (
                format!("{i},{:X},{i}.5", 0x12E0 + i % 16),
                Some(vec![i as f64, i as f64 + 0.5]),
            ),
        },
        ..STREAM
    },
];

#[test]
fn findings_stay_fixed() {
    let mut wrong = Vec::new();
    for f in FINDINGS {
        let mut p = stream(f.delimiter);
        let mut text = String::new();
        let mut want = Vec::new();
        for i in 0..f.lines {
            let (line, points) = (f.make)(i);
            text += &line;
            text += "\n";
            want.extend(points);
        }
        let mut got = rows_of(&feed(p.as_mut(), text.as_bytes()));
        // 加列之前的行短一些
        let width = p.channels().len();
        got.iter_mut().for_each(|r| r.resize(width, GAP));
        let channels = join(
            p.channels().iter().map(|c| match c.unit.as_str() {
                "" => c.name.clone(),
                unit => format!("{}<{unit}>", c.name),
            }),
            "|",
        );
        if channels != f.channels || !same_rows(&got, &want) {
            let at = got.iter().zip(&want).position(|(a, b)| !same(a, b));
            wrong.push(format!(
                "{}：{channels}，{} 行应为 {}，第 {at:?} 行起不同 {:?}",
                f.title,
                got.len(),
                want.len(),
                at.map(|n| (&got[n], &want[n]))
            ));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}
