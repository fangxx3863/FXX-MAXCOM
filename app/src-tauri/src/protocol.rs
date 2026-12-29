//! CAN 面板复用原会话的收发通道。仅将文本编解码和只读 DBC 资源暴露给 WebView。
use maxcom_core::protocol::{Dbc, Decoded, Frame};
use tauri::{Manager, Resource, ResourceId, Webview};

struct Database(Dbc);
impl Resource for Database {}

/// 一次导入，后续每批只传资源号。各标签独立管理，替换或关闭时释放。
#[tauri::command]
pub async fn can_import_dbc(webview: Webview, text: String) -> Result<ResourceId, usize> {
    if text.len() > 4 * 1024 * 1024 {
        return Err(0);
    }
    let db = tauri::async_runtime::spawn_blocking(move || Dbc::parse(&text))
        .await
        .map_err(|_| 0usize)??;
    Ok(webview.resources_table().add(Database(db)))
}

#[tauri::command]
pub async fn can_decode(
    webview: Webview,
    lines: Vec<String>,
    rid: Option<ResourceId>,
) -> Result<Vec<Option<Decoded>>, String> {
    let db = rid
        .map(|id| webview.resources_table().get::<Database>(id))
        .transpose()
        .map_err(|e| e.to_string())?;
    Ok(lines
        .iter()
        .map(|line| Frame::parse(line).map(|frame| frame.decode(db.as_ref().map(|db| &db.0))))
        .collect())
}

#[tauri::command]
pub fn can_encode(
    id: String,
    extended: bool,
    data: String,
    remote: Option<u8>,
    slcan: bool,
) -> Option<String> {
    Frame::new(&id, extended, &data, remote).map(|frame| frame.encode(slcan))
}
