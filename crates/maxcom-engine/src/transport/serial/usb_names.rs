//! 按 PortName 找到 COM 节点，再沿它自己的设备链取物理 USB 名称。
//! 只看 Windows 已缓存的 PnP 属性，不打开串口或 USB 设备。
use super::PortInfo;

#[cfg(windows)]
pub(super) use win32::with_products;

/// VID/PID 仅用于校验当前链，不能拿它跨设备找名字。遇到物理设备即停止，
/// 即使它没有产品名也不能继续向上读取集线器。
fn usb_device(
    port: &PortInfo,
    mut node: u32,
    instance_id: impl Fn(u32) -> Option<String>,
    parent: impl Fn(u32) -> Option<u32>,
) -> Option<u32> {
    let expected = format!("VID_{:04X}&PID_{:04X}", port.vid?, port.pid?);
    // 兼容 FTDIBUS 等中间子节点、复合设备的 MI_xx 接口。限制深度防止异常设备链。
    for _ in 0..8 {
        let id = instance_id(node)?.to_ascii_uppercase();
        if let Some(usb) = id.strip_prefix("USB\\") {
            let hardware = usb.split('\\').next()?;
            let tail = hardware.strip_prefix(&expected)?;
            if tail.is_empty() {
                return Some(node);
            }
            if !tail.starts_with("&MI_") {
                return None;
            }
        }
        node = parent(node)?;
    }
    None
}

/// 以驱动的本地化设备说明为准。即使用的是 usbser.inf，也要保留自定义友好名。
fn is_generic(port: &PortInfo, inf: &str, description: &str) -> bool {
    let inf = inf.rsplit(['\\', '/']).next().unwrap_or_default();
    if !inf.eq_ignore_ascii_case("usbser.inf") || description.trim().is_empty() {
        return false;
    }
    let name = port.description.trim();
    let label = name
        .strip_suffix(&format!("({})", port.device))
        .or_else(|| name.strip_suffix(&format!("（{}）", port.device)))
        .unwrap_or(name);
    label.trim_end().eq_ignore_ascii_case(description.trim())
}

#[cfg(windows)]
mod win32 {
    use super::{is_generic, usb_device, PortInfo};
    use std::{collections::HashMap, mem::size_of, ptr};
    use windows_sys::core::w;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_PropertyW, CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Parent,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiOpenDevRegKey, CR_SUCCESS, DICS_FLAG_GLOBAL, DIGCF_PRESENT, DIREG_DEV,
        GUID_DEVCLASS_MODEM, GUID_DEVCLASS_PORTS, HDEVINFO, MAX_DEVICE_ID_LEN, SP_DEVINFO_DATA,
    };
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_BusReportedDeviceDesc, DEVPKEY_Device_DeviceDesc,
        DEVPKEY_Device_DriverInfPath, DEVPROP_TYPE_STRING,
    };
    use windows_sys::Win32::Foundation::{DEVPROPKEY, ERROR_SUCCESS, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegGetValueW, KEY_QUERY_VALUE, RRF_RT_REG_SZ,
    };

    struct DeviceList(HDEVINFO);
    impl Drop for DeviceList {
        fn drop(&mut self) {
            // SAFETY: 只封装成功创建的列表，由本类型独占并释放一次。
            unsafe {
                SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }

    fn text(buf: &[u16]) -> Option<String> {
        let end = buf.iter().position(|ch| *ch == 0)?;
        let value = String::from_utf16(&buf[..end]).ok()?.trim().to_owned();
        (!value.is_empty()).then_some(value)
    }

    fn port_name(list: &DeviceList, dev: &SP_DEVINFO_DATA) -> Option<String> {
        let mut buf = [0u16; 64];
        let mut bytes = size_of_val(&buf) as u32;
        // SAFETY: dev 属于仍存活的 list；缓冲区大小以字节传入，只查询 PortName。
        unsafe {
            let key =
                SetupDiOpenDevRegKey(list.0, dev, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_QUERY_VALUE);
            if key == INVALID_HANDLE_VALUE {
                return None;
            }
            let result = RegGetValueW(
                key,
                ptr::null(),
                w!("PortName"),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            );
            RegCloseKey(key);
            (result == ERROR_SUCCESS).then(|| text(&buf))?
        }
    }

    fn instance_id(node: u32) -> Option<String> {
        let mut buf = [0u16; MAX_DEVICE_ID_LEN as usize];
        // SAFETY: 这里的长度单位是 UTF-16 字符。
        let result = unsafe { CM_Get_Device_IDW(node, buf.as_mut_ptr(), MAX_DEVICE_ID_LEN, 0) };
        (result == CR_SUCCESS).then(|| text(&buf))?
    }

    fn parent(node: u32) -> Option<u32> {
        let mut parent = 0;
        // SAFETY: 输出指针指向一个本地 DEVINST。
        let result = unsafe { CM_Get_Parent(&mut parent, node, 0) };
        (result == CR_SUCCESS).then_some(parent)
    }

    fn property(node: u32, key: &DEVPROPKEY) -> Option<String> {
        let mut buf = [0u16; 512];
        let mut bytes = size_of_val(&buf) as u32;
        let mut ty = 0;
        // SAFETY: 缓冲区按 UTF-16 对齐，长度以字节传入。缺失、过长或类型不符均忽略。
        let result = unsafe {
            CM_Get_DevNode_PropertyW(node, key, &mut ty, buf.as_mut_ptr().cast(), &mut bytes, 0)
        };
        (result == CR_SUCCESS && ty == DEVPROP_TYPE_STRING).then(|| text(&buf))?
    }

    pub(crate) fn with_products(mut ports: Vec<PortInfo>) -> Vec<PortInfo> {
        let mut by_name: HashMap<_, _> = ports
            .iter_mut()
            .filter(|p| !p.device.is_empty() && p.vid.is_some() && p.pid.is_some())
            .map(|p| (p.device.to_ascii_uppercase(), p))
            .collect();
        // 与 serialport 使用相同的设备安装类和在场条件，按类枚举一次即可。
        for class in [GUID_DEVCLASS_PORTS, GUID_DEVCLASS_MODEM] {
            if by_name.is_empty() {
                break;
            }
            // SAFETY: class 是系统安装类 GUID。只请求在场设备，无窗口或枚举器参数。
            let raw = unsafe {
                SetupDiGetClassDevsW(&class, ptr::null(), ptr::null_mut(), DIGCF_PRESENT)
            };
            if raw == INVALID_HANDLE_VALUE as isize {
                continue;
            }
            let list = DeviceList(raw);
            let mut dev = SP_DEVINFO_DATA {
                cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                ..Default::default()
            };
            for index in 0.. {
                // SAFETY: list 持有有效句柄，dev 按 API 要求传入结构体大小。
                if by_name.is_empty()
                    || unsafe { SetupDiEnumDeviceInfo(list.0, index, &mut dev) } == 0
                {
                    break;
                }
                let (mut status, mut problem) = (0, 0);
                // SAFETY: 输出参数均为局部变量；与 serialport 一样排除停用的端口。
                if unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, dev.DevInst, 0) }
                    != CR_SUCCESS
                    || problem != 0
                {
                    continue;
                }
                let Some(name) = port_name(&list, &dev) else {
                    continue;
                };
                let name = name.to_ascii_uppercase();
                let Some(port) = by_name.get_mut(&name) else {
                    continue;
                };
                let Some(device) = usb_device(port, dev.DevInst, instance_id, parent) else {
                    continue;
                };
                port.usb_product = property(device, &DEVPKEY_Device_BusReportedDeviceDesc);
                if let (Some(inf), Some(desc)) = (
                    property(dev.DevInst, &DEVPKEY_Device_DriverInfPath),
                    property(dev.DevInst, &DEVPKEY_Device_DeviceDesc),
                ) {
                    port.system_generic = is_generic(port, &inf, &desc);
                }
                by_name.remove(&name);
            }
        }
        ports
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, description: &str) -> PortInfo {
        // 两个同型、无序列号的串口，旧版 JSON 不带显示字段。
        serde_json::from_value(serde_json::json!({
            "device":name, "description":description, "port_type":"usb", "vid":0x1234, "pid":0xABCD
        }))
        .unwrap()
    }

    #[test]
    fn identical_devices_resolve_only_their_own_composite_parent() {
        let id = |node| {
            Some(
                match node {
                    1 | 3 => r"USB\VID_1234&PID_ABCD&MI_00\6&abc&0&0000",
                    2 => r"USB\VID_1234&PID_ABCD\5&abc&0&1",
                    4 => r"usb\vid_1234&pid_abcd\5&abc&0&2",
                    _ => return None,
                }
                .into(),
            )
        };
        let parent = |node| match node {
            1 => Some(2),
            3 => Some(4),
            _ => None,
        };
        assert_eq!(usb_device(&port("COM1", ""), 1, id, parent), Some(2));
        assert_eq!(usb_device(&port("COM2", ""), 3, id, parent), Some(4));
    }

    #[test]
    fn bridge_stops_at_physical_device_even_when_product_is_missing() {
        let port = port("COM8", "Driver Name");
        let id = |node| {
            Some(
                match node {
                    1 => r"FTDIBUS\VID_1234+PID_ABCD+A\0000",
                    2 => r"USB\VID_1234&PID_ABCD\A",
                    _ => panic!("不应查询上游集线器"),
                }
                .into(),
            )
        };
        let parent = |node| {
            assert_eq!(node, 1);
            Some(2)
        };
        assert_eq!(usb_device(&port, 1, id, parent), Some(2));
        assert_eq!(usb_device(&port, 2, id, parent), Some(2));
        assert_eq!(port.description, "Driver Name");
        assert!(port.usb_product.is_none() && !port.system_generic);
    }

    #[test]
    fn missing_or_mismatched_nodes_do_not_borrow_another_product() {
        let port = port("COM2", "");
        let id = |node| {
            Some(
                match node {
                    1 => r"USB\VID_1234&PID_ABCD&MI_02\A",
                    2 => r"USB\VID_1234&PID_DEAD\B",
                    3 => r"USB\ROOT_HUB30\C",
                    _ => return None,
                }
                .into(),
            )
        };
        assert_eq!(usb_device(&port, 1, id, |_| None), None);
        assert_eq!(usb_device(&port, 1, id, |_| Some(2)), None);
        assert_eq!(usb_device(&port, 1, id, |_| Some(3)), None);
        assert_eq!(usb_device(&port, 1, id, |_| Some(4)), None);
        assert_eq!(usb_device(&port, 1, id, |_| Some(1)), None);
    }

    #[test]
    fn localized_driver_defaults_do_not_hide_custom_names() {
        let default = port("COM9", "Dispositif série USB (COM9)");
        let description = "Dispositif série USB";
        assert!(is_generic(&default, "USBSer.Inf", description));
        assert!(is_generic(
            &port("COM1", "USB 串行设备（COM1）"),
            "usbser.inf",
            "USB 串行设备"
        ));
        assert!(!is_generic(&default, "oem42.inf", description));
        assert!(!is_generic(
            &port("COM9", "Controller (COM9)"),
            "usbser.inf",
            description
        ));
        assert!(!is_generic(&default, "usbser.inf", ""));
    }
}
