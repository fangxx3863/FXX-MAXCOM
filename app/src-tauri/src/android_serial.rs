//! Android USB Host。只有枚举、打开时传 JSON，读写直接在引擎线程上交换 byte[]。
//! 不把 Activity、串口或 JNI 接口暴露给 WebView。
use jni::{
    errors::Result as JniResult,
    objects::{GlobalRef, JByteArray, JObject, JString},
    JNIEnv, JavaVM,
};
use maxcom_engine::transport::{
    AndroidSerial, ConnConfig, ConnPair, PortInfo, TransportRead, TransportWrite, ANDROID_SERIAL,
};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

struct Driver {
    vm: Arc<JavaVM>,
    usb: GlobalRef,
}

// Java 的 UsbSerial 只保留 Application Context。Activity 重建时沿用第一次注册的驱动。
#[no_mangle]
pub extern "system" fn Java_fun_fangxx_maxcom_UsbSerial_install(env: JNIEnv, usb: JObject) {
    if let (Ok(vm), Ok(usb)) = (env.get_java_vm(), env.new_global_ref(usb)) {
        let _ = ANDROID_SERIAL.set(Box::new(Driver {
            vm: Arc::new(vm),
            usb,
        }));
    }
}

// 读线程常驻，JNI 局部引用必须随每次操作回收。把 Java 异常带回会话并清掉挂起状态。
fn call<T>(vm: &JavaVM, f: impl FnOnce(&mut JNIEnv) -> JniResult<T>) -> io::Result<T> {
    let mut env = vm
        .attach_current_thread_permanently()
        .map_err(io::Error::other)?;
    let result = env.with_local_frame(16, f);
    match result {
        Ok(value) => Ok(value),
        Err(e) => {
            let message = env.with_local_frame(8, |env| -> JniResult<String> {
                let ex = env.exception_occurred()?;
                env.exception_clear()?;
                if ex.is_null() {
                    return Ok(e.to_string());
                }
                let text = env
                    .call_method(ex, "toString", "()Ljava/lang/String;", &[])?
                    .l()?;
                let message = env.get_string(&JString::from(text))?.into();
                Ok(message)
            });
            let _ = env.exception_clear();
            Err(io::Error::other(message.unwrap_or_else(|_| e.to_string())))
        }
    }
}

impl AndroidSerial for Driver {
    fn discover(&self) -> Vec<PortInfo> {
        let json: io::Result<String> = call(&self.vm, |env| {
            let list = env
                .call_method(&self.usb, "list", "()Ljava/lang/String;", &[])?
                .l()?;
            let text = env.get_string(&JString::from(list))?.into();
            Ok(text)
        });
        json.and_then(|s| serde_json::from_str(&s).map_err(io::Error::other))
            .unwrap_or_default()
    }

    fn open(&self, config: &ConnConfig, cancel: &AtomicBool) -> io::Result<ConnPair> {
        let ConnConfig::Serial { port, baud, .. } = config else {
            return Err(io::Error::other("不是串口配置"));
        };
        let json = serde_json::to_string(config).map_err(io::Error::other)?;
        let handle = call(&self.vm, |env| {
            let text = env.new_string(json)?;
            let obj = env
                .call_method(
                    &self.usb,
                    "prepare",
                    "(Ljava/lang/String;)Lfun/fangxx/maxcom/UsbSerial$Connection;",
                    &[(&text).into()],
                )?
                .l()?;
            env.new_global_ref(obj)
        })?;
        let link = Arc::new(Link {
            vm: self.vm.clone(),
            handle,
            closed: AtomicBool::new(false),
        });
        let start = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("已取消串口连接"));
            }
            if call(&self.vm, |env| {
                env.call_method(&link.handle, "pollOpen", "()Z", &[])?.z()
            })? {
                break;
            }
            if start.elapsed() >= Duration::from_secs(60) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "等待 Android USB 授权超时",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(ConnPair {
            label: format!("串口 {port} @ {baud}"),
            read: Box::new(Reader(link.clone())),
            write: Box::new(Writer {
                link,
                cancel: None,
                chunk: (baud / 20).clamp(1, 4096) as usize,
            }),
        })
    }
}

struct Link {
    vm: Arc<JavaVM>,
    handle: GlobalRef,
    closed: AtomicBool,
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = call(&self.vm, |env| {
            env.call_method(&self.handle, "close", "()V", &[])?.v()
        });
    }
}

struct Reader(Arc<Link>);

impl TransportRead for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let bytes = call(&self.0.vm, |env| {
            let data = env
                .call_method(
                    &self.0.handle,
                    "read",
                    "(I)[B",
                    &[(buf.len() as i32).into()],
                )?
                .l()?;
            env.convert_byte_array(JByteArray::from(data))
        })?;
        buf[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
    }
}

struct Writer {
    link: Arc<Link>,
    cancel: Option<Arc<AtomicBool>>,
    chunk: usize,
}

impl Writer {
    fn line(&self, method: &str, on: bool) -> io::Result<()> {
        call(&self.link.vm, |env| {
            env.call_method(&self.link.handle, method, "(Z)V", &[on.into()])?
                .v()
        })
    }
}

impl TransportWrite for Writer {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        // 控制单次阻塞时长，使低波特率发送及文件传输也能取消。
        for chunk in data.chunks(self.chunk) {
            if self.link.closed.load(Ordering::Acquire)
                || self
                    .cancel
                    .as_ref()
                    .is_some_and(|v| v.load(Ordering::Relaxed))
            {
                return Err(io::Error::other("串口发送已取消"));
            }
            call(&self.link.vm, |env| {
                let array = env.byte_array_from_slice(chunk)?;
                env.call_method(&self.link.handle, "write", "([B)V", &[(&array).into()])?
                    .v()
            })?;
        }
        Ok(())
    }

    fn set_dtr(&mut self, on: bool) -> io::Result<()> {
        self.line("dtr", on)
    }

    fn set_rts(&mut self, on: bool) -> io::Result<()> {
        self.line("rts", on)
    }

    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }
}
