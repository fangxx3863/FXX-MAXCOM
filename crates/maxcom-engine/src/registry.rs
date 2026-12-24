//! 会话登记表：id → 会话。外壳（Tauri 命令、MCP）经它创建、查找与关闭会话。
//!
//! 关闭分两步：先从表里移除（立即），再断开连接（可能要几秒：处理积压的数据、等串口把话说完），
//! 后者可以放到别的线程去做，界面不必等。断开完成之前，同一个 id 不会被重新创建出来，
//! 否则新旧两个会话会抢同一个设备。

use crate::session::SessionManager;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// 等旧会话断开的上限，以防驱动卡死时把调用方一起拖住
const CLOSING_LIMIT: Duration = Duration::from_secs(10);

struct Entry {
    mgr: Arc<SessionManager>,
    /// 界面上有这个标签页；否则是 MCP 自己建的
    tab: bool,
}

#[derive(Default)]
struct Table {
    open: HashMap<String, Entry>,
    /// 已移除、正在断开
    closing: HashSet<String>,
    /// 用户关掉的标签页，见 [`SessionRegistry::tab`]
    closed: HashSet<String>,
}

#[derive(Clone, Default)]
pub struct SessionRegistry(Arc<(Mutex<Table>, Condvar)>);

impl SessionRegistry {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.0 .0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get(&self, id: &str) -> Option<Arc<SessionManager>> {
        self.table().open.get(id).map(|e| e.mgr.clone())
    }

    /// 顺序不定
    pub fn ids(&self) -> Vec<String> {
        self.table().open.keys().cloned().collect()
    }

    /// 取会话，没有就创建一个没有标签页的（MCP 用）。
    /// 同名的旧会话还在断开时先等它完成，因此不得在界面线程上调用。
    pub fn get_or_create(
        &self,
        id: &str,
        create: impl FnOnce() -> SessionManager,
    ) -> Arc<SessionManager> {
        let busy = |t: &mut Table| !t.open.contains_key(id) && t.closing.contains(id);
        let (mut table, _) = (self.0 .1)
            .wait_timeout_while(self.table(), CLOSING_LIMIT, busy)
            .unwrap_or_else(|e| e.into_inner());
        let new = || Entry {
            mgr: Arc::new(create()),
            tab: false,
        };
        let entry = table.open.entry(id.into()).or_insert_with(new);
        entry.mgr.clone()
    }

    /// 标签页的会话，第一次用到时创建；从不等待。
    ///
    /// 关掉的标签页返回 `None`：在途的异步命令、或弹出的独立窗口仍可能带着旧 id 调用，
    /// 复活出来的会话没有界面，却占着设备、一直留在 MCP 的列表里。
    pub fn tab(
        &self,
        id: &str,
        create: impl FnOnce() -> SessionManager,
    ) -> Option<Arc<SessionManager>> {
        let mut table = self.table();
        if !table.open.contains_key(id) {
            if table.closed.contains(id) || table.closing.contains(id) {
                return None;
            }
            let mgr = Arc::new(create());
            table.open.insert(id.into(), Entry { mgr, tab: true });
        }
        table.open.get(id).map(|e| e.mgr.clone())
    }

    /// 用户关掉了标签页：从表里移除会话。返回的 [`Closing`] 负责断开，丢弃它之前同名会话不会重新出现。
    pub fn begin_close(&self, id: &str) -> Option<Closing> {
        let mut table = self.table();
        table.closed.insert(id.into());
        self.remove(table, id)
    }

    /// MCP 关闭会话，断开之后返回；返回会话是否已移除。
    ///
    /// 有标签页的只断开：标签页还开着，移除会话的话它的设置、未保存的捕获就没了，
    /// 而界面上看起来一切照旧。
    pub fn release(&self, id: &str) -> bool {
        let table = self.table();
        match table.open.get(id) {
            Some(Entry { mgr, tab: true }) => {
                let mgr = mgr.clone();
                drop(table);
                mgr.disconnect();
                false
            }
            _ => {
                if let Some(closing) = self.remove(table, id) {
                    closing.finish();
                }
                true
            }
        }
    }

    fn remove(&self, mut table: MutexGuard<'_, Table>, id: &str) -> Option<Closing> {
        let mgr = table.open.remove(id)?.mgr;
        table.closing.insert(id.into());
        drop(table);
        mgr.discard_captures();
        Some(Closing {
            registry: self.clone(),
            id: id.into(),
            mgr,
        })
    }

    /// 会话 `id`（`None` = 任何一个）是否正在传输文件
    pub fn is_transferring(&self, id: Option<&str>) -> bool {
        let table = self.table();
        let mut open = table.open.iter();
        open.any(|(k, e)| id.is_none_or(|id| id == k) && e.mgr.is_transferring())
    }

    /// 程序即将退出（进程直接结束，不会再有析构）：删掉捕获用的临时文件，中止正在进行的文件传输，
    /// 并等正在关闭的会话把话说完。
    ///
    /// 空闲的会话不去断开，免得一个卡死的设备拖慢每次退出。
    pub fn shutdown(&self) {
        let open: Vec<_> = (self.table().open.iter())
            .map(|(id, e)| (id.clone(), e.mgr.clone()))
            .collect();
        for (id, mgr) in open {
            mgr.discard_captures();
            if mgr.is_transferring() {
                // 要断开而不只是取消传输：后者会恢复会话，把端口又打开
                if let Some(closing) = self.begin_close(&id) {
                    std::thread::spawn(move || closing.finish());
                }
            }
        }
        let limit = Duration::from_secs(4);
        let _ = (self.0 .1).wait_timeout_while(self.table(), limit, |t| !t.closing.is_empty());
    }
}

#[must_use = "还要调用 finish 断开连接"]
pub struct Closing {
    registry: SessionRegistry,
    id: String,
    mgr: Arc<SessionManager>,
}

impl Closing {
    /// 断开连接、停线程；正在进行的连接尝试一并取消。可能要几秒。
    ///
    /// 必须显式断开，不能指望析构：对端不收时，等待中的发送任务还握着句柄，
    /// 而能让它放弃的正是这次断开。
    pub fn finish(self) {
        self.mgr.disconnect();
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        self.registry.table().closing.remove(&self.id);
        self.registry.0 .1.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{ConnState, LogEntryDto, SessionEvents};
    use std::time::Instant;

    struct Silent;
    impl SessionEvents for Silent {
        fn raw(&self, _: &[u8]) {}
        fn entries(&self, _: &[LogEntryDto]) {}
        fn state(&self, _: &ConnState) {}
    }
    fn new() -> SessionManager {
        SessionManager::new(Arc::new(Silent))
    }

    #[test]
    fn a_closed_id_disappears_at_once_and_comes_back_only_after_the_old_one_is_gone() {
        let reg = SessionRegistry::default();
        let old = reg.get_or_create("a", new);
        assert!(Arc::ptr_eq(&old, &reg.get_or_create("a", new)));
        let closing = reg.begin_close("a").unwrap();
        assert!(reg.get("a").is_none() && reg.ids().is_empty());
        assert!(reg.tab("a", new).is_none(), "不得复活");
        assert!(reg.begin_close("a").is_none());
        // 其他会话不受影响
        reg.get_or_create("b", new);

        let began = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                closing.finish();
            });
            let again = reg.get_or_create("a", new);
            assert!(
                began.elapsed() >= Duration::from_millis(200),
                "须等旧的断开"
            );
            assert!(!Arc::ptr_eq(&old, &again));
        });
        // 显式重新创建之后，照常可用
        assert!(reg.tab("a", new).is_some());
    }

    /// AI 收尾时关掉用户正看着的标签页的会话：只断开，设置与未保存的捕获都在，之后照常可用
    #[test]
    fn a_tab_keeps_its_session_when_mcp_closes_it() {
        let reg = SessionRegistry::default();
        let tab = reg.tab("t", new).unwrap();
        tab.start_capture().unwrap();
        assert!(!reg.release("t"));
        assert!(Arc::ptr_eq(&tab, &reg.tab("t", new).unwrap()));
        assert!(tab.capture_state().0);

        let own = reg.get_or_create("m", new);
        assert!(reg.release("m"));
        assert!(reg.get("m").is_none());
        assert!(!Arc::ptr_eq(&own, &reg.get_or_create("m", new)));

        // 界面从不等待旧会话断开
        let _closing = reg.begin_close("t").unwrap();
        let began = Instant::now();
        assert!(reg.tab("t", new).is_none());
        assert!(began.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn shutdown_removes_capture_files_and_waits_for_closing_sessions() {
        let reg = SessionRegistry::default();
        let open = reg.get_or_create("a", new);
        open.start_capture().unwrap();
        reg.get_or_create("b", new);
        let closing = reg.begin_close("b").unwrap();
        let began = Instant::now();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            closing.finish();
        });
        reg.shutdown();
        assert!(began.elapsed() >= Duration::from_millis(200));
        assert!(!open.capture_state().0);
        t.join().unwrap();
    }
}
