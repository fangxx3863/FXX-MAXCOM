//! 单个键值对的写法穷举：名字 × 分隔符 × 数值格式 × 单位写法 × 同一行里的位置。
//! 每种写法打印八行，名字、单位、数值都要原样画出来；画不对的必须列在例外里，
//! 例外修好了也要从那里删掉。
mod plot_util;

use std::collections::BTreeMap;

use plot_util::*;

const VALUES: [f64; 8] = [21.5, 21.75, -3.25, 22.0, 1021.5, 8.0, 8.5, 9.0];
const OTHERS: [f64; 8] = [1.5, 2.5, 3.5, 4.5, -5.5, 6.5, 7.5, 8.0];

const NAMES: &str = "T|temp|Temp1|ch1|PT100|kp2|adc[0]|adc[1].raw|motor.speed|m1.pid.kp|ax-raw|\
    left/speed|α|ω|θ|Δt|Ω_ref|温度|电机1转速|电池电压|VBAT+|V_bat|I2C_err|DS18B20|X|x|a|b|e|E1|0x40|\
    3V3|5V_rail|12V|CO2|PM2.5|PM10|H2O|CAN1|TIM2_CNT|u16Val|U1|mA|k|M|dB|std::x|foo.bar[2][3]|\
    %duty|_p|x_|T°|s/n|i|in|out|set|Hz|rpm|on|off|err|ok|nand|min|max|avg|id|time|t|\
    ts|tick|v1.2|a->b|Kp/Ki|Batt V|Bus Voltage|Motor 1 speed|Temp 2|Max. temp|3.3V rail|PM 2.5";

const SEPARATORS: [&str; 10] = ["=", ":", ": ", " = ", " : ", "：", "\t", "->", "=  ", ":  "];

const UNITS: &str = "V|mV|A|uA|µA|mΩ|kΩ|ohm|°C|℃|C|dBm|dB|m/s²|m/s^2|m/s2|rad/s|rpm|r/min|mAh|\
    %RH|%|ppm|lux|hPa|kPa|bar|psi|L/min|kHz|Hz|us|ms|min|s|G|g|gauss|uT|deg|LSB|counts|mm|N·m|Nm|\
    deg/s|°/s|mg/m3|ug/m³|μg/m3|uS/cm|pH|NTU|km/h|mV/V|W|kWh|Wh|RPM|K|cd/m²|mbar|MHz|KB|bytes|\
    kB/s|rps|steps|pF|nF|uH|mW/cm2|m³/h|SLPM|sccm|dBFS|°F|°|px|lbs|kg|t|N|kN|inch|ft|Bq|uSv/h|CPM|\
    bpm|BPM|%LEL|mmHg|cmH2O|Mbps|T|mT|VAR|kVA|MPa|pulses|ticks|pct|fps|ml|mL|cm|m|km|LPM|GPM|SPS|\
    h|d|hrs|A/m|V/m|sec|mol|dBuV|cps|raw|dL|Mbits/sec";

/// 数值格式 → 打印的字与它的值（None = 没有读数）
fn print(format: &str, x: f64) -> (String, Option<f64>) {
    let text = match format {
        "%d" => format!("{}", x.trunc()),
        "%+.2f" => format!("{x:+.2}"),
        "%.3e" => {
            let s = format!("{x:.3e}");
            let (m, e) = s.split_once('e').unwrap();
            let e: i32 = e.parse().unwrap();
            format!("{m}e{e:+03}")
        }
        "%8.2f" => format!("{x:8.2}"),
        "%08.2f" => format!("{x:08.2}"),
        "0x%X" if x < 0.0 => format!("-0x{:X}", -x as u32),
        "0x%X" => format!("0x{:X}", x as u32),
        "nan" if x == 22.0 => return ("nan".into(), None),
        "-0.00" if x == 22.0 => return ("-0.00".into(), Some(0.0)),
        _ => format!("{x:.2}"),
    };
    let value = match format {
        "%d" | "0x%X" => x.trunc(),
        _ => text.trim().parse().unwrap(),
    };
    (text, Some(value))
}

struct Style<'a> {
    name: &'a str,
    separator: &'a str,
    format: &'a str,
    unit: &'a str,
    /// 单位写在哪：`5V`、`5 V`、`5 [V]`、`5 (V)`、`T(V)=5`、`T [V]=5`
    place: &'a str,
    /// 同一行里另一个量放在哪
    layout: &'a str,
}

/// 返回出入；`None` = 全对
fn check(s: &Style) -> Option<String> {
    let (n, sep, u) = (s.name, s.separator, s.unit);
    let mut text = String::new();
    let mut want = vec![Vec::new(), Vec::new()];
    for (x, y) in VALUES.into_iter().zip(OTHERS) {
        let (digits, value) = print(s.format, x);
        let own = match s.place {
            "5V" => format!("{n}{sep}{digits}{u}"),
            "5 V" => format!("{n}{sep}{digits} {u}"),
            "5 [V]" => format!("{n}{sep}{digits} [{u}]"),
            "5 (V)" => format!("{n}{sep}{digits} ({u})"),
            "T(V)" => format!("{n}({u}){sep}{digits}"),
            _ => format!("{n} [{u}]{sep}{digits}"),
        };
        let other = format!("zz{sep}{y:.2}");
        text += &match s.layout {
            "单独" => own,
            "逗号" => format!("{own}, {other}"),
            "空格" => format!("{own} {other}"),
            _ => format!("{other} {own}"),
        };
        text += "\n";
        want[0].push(value.unwrap_or(f64::NAN));
        want[1].push(y);
    }
    if s.layout == "单独" {
        want.pop();
    }
    let mut p = parser("", None, maxcom_core::plot::format::AsciiSplit::Channel, 0);
    let rows = rows_of(&feed(p.as_mut(), text.as_bytes()));
    let channels = p.channels();
    let line = text.lines().next().unwrap();
    if channels.len() != want.len() {
        let names: Vec<_> = channels.iter().map(|c| c.name.as_str()).collect();
        return Some(format!("{line}\t{names:?}"));
    }
    let main = channels.iter().position(|c| c.name != "zz").unwrap_or(0);
    let column = |i: usize| rows.iter().map(|r| r[i]).collect::<Vec<_>>();
    if !same(&column(main), &want[0]) || (want.len() > 1 && !same(&column(1 - main), &want[1])) {
        return Some(format!("{line}\t数值不对"));
    }
    let c = &channels[main];
    // `Bus Voltage` 会拆成组和字段，叫 `Bus.Voltage`
    let words = |s: &str| s.replace('.', " ").split_whitespace().collect::<String>();
    (words(&c.name) != words(n) || c.unit != u).then(|| format!("{line}\t{}<{}>", c.name, c.unit))
}

fn sweep(styles: impl Iterator<Item = Style<'static>>, key: fn(&Style) -> String, known: &[&str]) {
    let mut wrong: BTreeMap<String, (usize, String)> = BTreeMap::new();
    let mut total = 0;
    for s in styles {
        total += 1;
        if let Some(diff) = check(&s) {
            wrong.entry(key(&s)).or_insert((0, diff)).0 += 1;
        }
    }
    let new: Vec<_> = wrong
        .iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .collect();
    assert!(new.is_empty(), "共 {total} 种写法\n{new:#?}");
    let fixed: Vec<_> = known.iter().filter(|k| !wrong.contains_key(**k)).collect();
    assert!(fixed.is_empty(), "已经画对，从例外里删掉：{fixed:?}");
}

const LAYOUTS: [&str; 4] = ["单独", "逗号", "空格", "在后"];

#[test]
fn every_name_survives_every_separator() {
    let styles = NAMES.split('|').flat_map(|name| {
        SEPARATORS.iter().flat_map(move |separator| {
            LAYOUTS.iter().map(move |layout| Style {
                name,
                separator,
                format: "%.2f",
                unit: "",
                place: "5V",
                layout,
            })
        })
    });
    sweep(
        styles,
        |s| match s.separator {
            "\t" | "->" => format!("{}{}", s.name, s.separator),
            _ => format!("{} {}", s.name, s.layout),
        },
        &[
            // 名字和数一样、或者像连接词：空白列与箭头分不清哪边是名字
            "0x40\t",
            "0x40->",
            "12V\t",
            "12V->",
            "5V_rail\t",
            "5V_rail->",
            "PM 2.5\t",
            "PM 2.5->",
            "Temp 2\t",
            "Temp 2->",
            "VBAT+\t",
            "VBAT+->",
            "a\t",
            "in\t",
            "on\t",
            "err\t",
            // 制表符隔开的几个词是表格的几列
            "Batt V\t",
            "Bus Voltage\t",
            "Max. temp\t",
            "Max. temp->",
            "Motor 1 speed\t",
            // 行首之外的 `3.3V rail` 分不清是读数还是名字
            "3.3V rail\t",
            "3.3V rail->",
            "3.3V rail 在后",
        ],
    );
}

#[test]
fn every_unit_survives_every_place() {
    let places = ["5V", "5 V", "5 [V]", "5 (V)", "T(V)", "T [V]"];
    let styles = ["T1", "volt", "温度"].into_iter().flat_map(move |name| {
        UNITS.split('|').flat_map(move |unit| {
            places.into_iter().flat_map(move |place| {
                ["=", ": "].into_iter().flat_map(move |separator| {
                    LAYOUTS.iter().map(move |layout| Style {
                        name,
                        separator,
                        format: "%.2f",
                        unit,
                        place,
                        layout,
                    })
                })
            })
        })
    });
    sweep(
        styles,
        |s| format!("{} {}", s.unit, s.place),
        &[
            // 单个字母、`raw` 隔着空格更像下一个名字；d、t 从不当单位
            "G 5 V", "raw 5 V", "d 5 V", "d 5 [V]", "d 5 (V)", "d T(V)", "d T [V]", "t 5 V",
            "t 5 [V]", "t 5 (V)", "t T(V)", "t T [V]",
        ],
    );
}

#[test]
fn every_number_format_survives_every_unit() {
    let formats = [
        "%d", "%+.2f", "%.3e", "%8.2f", "%08.2f", "0x%X", "nan", "-0.00",
    ];
    let units = [
        "", "V", "mA", "%", "°C", "rpm", "A", "C", "F", "B", "x", "s", "m/s²", "K",
    ];
    let names = ["T1", "a", "温度", "adc[0]", "m1.pid.kp", "Bus Voltage"];
    let styles = names.into_iter().flat_map(move |name| {
        units.into_iter().flat_map(move |unit| {
            SEPARATORS.iter().flat_map(move |separator| {
                formats.into_iter().flat_map(move |format| {
                    ["5V", "5 V", "5 (V)"].into_iter().flat_map(move |place| {
                        LAYOUTS.iter().map(move |layout| Style {
                            name,
                            separator,
                            format,
                            unit,
                            place,
                            layout,
                        })
                    })
                })
            })
        })
    });
    // `0x15C` 分不清是单位还是数字；`T1->nanV` 是一个名字
    let real = |s: &Style| match (s.format, s.unit) {
        (_, "") => s.place == "5V",
        ("0x%X", "A" | "B" | "C" | "F") => s.place != "5V",
        ("nan", _) => s.place != "5V" || s.separator != "->",
        _ => true,
    };
    sweep(
        styles.filter(real),
        |s| match s.separator {
            "\t" => format!("{}\t", s.name),
            _ => format!("{} {}", s.unit, s.place),
        },
        &[
            "x 5 V",
            "a\t",
            "Bus Voltage\t",
            "T1\t",
            "adc[0]\t",
            "m1.pid.kp\t",
            "温度\t",
        ],
    );
}
