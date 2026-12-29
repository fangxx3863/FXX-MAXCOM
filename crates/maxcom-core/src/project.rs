//! .maxcomprj v1。只在内存处理白名单条目，不解压到文件系统。
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

pub const MAX_BYTES: u64 = 16 * 1024 * 1024;
type Fields = BTreeMap<String, String>;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub name: String,
    pub snapshot: Fields,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    project: Metadata,
}

#[derive(Serialize, Deserialize)]
struct Metadata {
    version: u32,
    name: String,
}

const FILES: [&str; 5] = [
    "transport.toml",
    "commands.json",
    "filters.toml",
    "plots/main.toml",
    "view_state.toml",
];

fn file_for(key: &str) -> Option<usize> {
    match key {
        // 连接凭据和定时开关不随工程传播。
        "conn.sshpass" | "conn.sshkey" | "conn.sshpassphrase" | "timer" => None,
        "msjson" => Some(1),
        "rulesjson" | "quickfilter" => Some(2),
        s if s.starts_with("conn.") => Some(0),
        s if s.starts_with("plot.") => Some(3),
        "encoding" | "idletimeout" | "autoscroll" | "splitmode" | "tsmode" | "localecho"
        | "hexdisp" | "sendmode" | "newline" | "send.checksum" | "send.endian" | "timerms"
        | "direct" | "protjson" | "tooljson" => Some(4),
        _ => None,
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn check_commands(text: &str) -> Result<(), String> {
    let rows: Vec<serde_json::Map<String, serde_json::Value>> =
        serde_json::from_str(text).map_err(err)?;
    if rows.len() > 10000 {
        return Err("命令数量超过上限".into());
    }
    // 与 MultiSend 的行格式一致。早期工程以 text 表示命令，前端恢复时会归一化。
    for row in rows {
        if !row
            .get("content")
            .or_else(|| row.get("text"))
            .is_some_and(serde_json::Value::is_string)
            || ["enabled", "hex"]
                .iter()
                .any(|key| row.get(*key).is_some_and(|v| !v.is_boolean()))
            || row
                .get("delayMs")
                .is_some_and(|v| !v.as_u64().is_some_and(|ms| (10..=86_400_000).contains(&ms)))
        {
            return Err("发送命令格式错误".into());
        }
    }
    Ok(())
}

impl Project {
    pub fn pack(&self) -> Result<Vec<u8>, String> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let mut remaining = MAX_BYTES;
        let mut append = |path: &str, data: String| -> Result<(), String> {
            remaining = remaining.checked_sub(data.len() as u64).ok_or("工程过大")?;
            writer
                .start_file(
                    path,
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
                )
                .map_err(err)?;
            writer.write_all(data.as_bytes()).map_err(err)
        };
        let meta = Manifest {
            project: Metadata {
                version: 1,
                name: self.name.clone(),
            },
        };
        append("project.toml", toml::to_string(&meta).map_err(err)?)?;
        for (i, path) in FILES.iter().enumerate() {
            let data = if i == 1 {
                let commands = self
                    .snapshot
                    .get("msjson")
                    .map(String::as_str)
                    .unwrap_or("[]");
                check_commands(commands)?;
                commands.to_owned()
            } else {
                let fields: BTreeMap<_, _> = self
                    .snapshot
                    .iter()
                    .filter(|(k, _)| file_for(k) == Some(i))
                    .collect();
                toml::to_string(&fields).map_err(err)?
            };
            append(path, data)?;
        }
        let bytes = writer.finish().map_err(err)?.into_inner();
        if bytes.len() as u64 > MAX_BYTES {
            return Err("工程过大".into());
        }
        Ok(bytes)
    }

    pub fn unpack(data: &[u8]) -> Result<Self, String> {
        if data.len() as u64 > MAX_BYTES {
            return Err("工程过大".into());
        }
        let mut archive = ZipArchive::new(Cursor::new(data)).map_err(err)?;
        let mut remaining = MAX_BYTES;
        let mut read = |name: &str| -> Result<Option<String>, String> {
            let entry = match archive.by_name(name) {
                Ok(entry) => entry,
                Err(zip::result::ZipError::FileNotFound) => return Ok(None),
                Err(e) => return Err(err(e)),
            };
            if entry.size() > remaining {
                return Err("工程展开后过大".into());
            }
            let mut text = String::new();
            entry
                .take(remaining + 1)
                .read_to_string(&mut text)
                .map_err(err)?;
            remaining = remaining
                .checked_sub(text.len() as u64)
                .ok_or("工程展开后过大")?;
            Ok(Some(text))
        };
        let meta: Manifest =
            toml::from_str(&read("project.toml")?.ok_or("缺少 project.toml")?).map_err(err)?;
        if meta.project.version != 1 {
            return Err(format!("不支持的工程版本 {}", meta.project.version));
        }
        let mut snapshot = Fields::new();
        for (i, path) in FILES.iter().enumerate() {
            let Some(text) = read(path)? else { continue };
            if i == 1 {
                check_commands(&text)?;
                snapshot.insert("msjson".to_owned(), text);
            } else {
                let fields: Fields = toml::from_str(&text).map_err(err)?;
                snapshot.extend(
                    fields
                        .into_iter()
                        .filter(|(key, _)| file_for(key) == Some(i)),
                );
            }
        }
        Ok(Self {
            name: meta.project.name,
            snapshot,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_skips_credentials() {
        let mut p = Project {
            name: "台架".into(),
            snapshot: [
                ("conn.port", "COM8"),
                ("conn.baud", "9600"),
                ("conn.sshpass", "private"),
                ("msjson", r#"[{"text":"AT\r\n"}]"#),
                ("rulesjson", r#"{"colors":[],"filters":[]}"#),
                ("quickfilter", "speed"),
                ("plot.ch", "[1,2]"),
                ("encoding", "UTF-8"),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        };
        let data = p.pack().unwrap();
        assert!(!data.windows(7).any(|v| v == b"private"));
        p.snapshot.remove("conn.sshpass");
        assert_eq!(Project::unpack(&data).unwrap(), p);
    }

    fn minimal(version: u32) -> Vec<u8> {
        let mut w = ZipWriter::new(Cursor::new(Vec::new()));
        w.start_file("project.toml", SimpleFileOptions::default())
            .unwrap();
        write!(w, "[project]\nname='test'\nversion={version}").unwrap();
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn minimal_v1_uses_defaults() {
        assert!(Project::unpack(&minimal(1)).unwrap().snapshot.is_empty());
        assert!(Project::unpack(&minimal(2)).is_err());
        assert!(Project::unpack(b"bad zip").is_err());
        assert!(check_commands("null").is_err());
        assert!(check_commands(r#"[{"content":1}]"#).is_err());
        assert!(check_commands(r#"[{"content":"AT","enabled":"no"}]"#).is_err());
        assert!(check_commands(r#"[{"content":"AT","delayMs":0}]"#).is_err());
        assert!(check_commands(r#"[{"content":"AT","delayMs":100,"hex":false}]"#).is_ok());
    }
}
