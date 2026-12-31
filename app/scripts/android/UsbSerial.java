package fun.fangxx.maxcom;

import android.app.PendingIntent;
import android.content.BroadcastReceiver;
import android.content.Context;
import android.content.Intent;
import android.content.IntentFilter;
import android.hardware.usb.UsbDevice;
import android.hardware.usb.UsbDeviceConnection;
import android.hardware.usb.UsbManager;
import android.os.Build;
import android.os.SystemClock;
import androidx.annotation.Keep;
import com.hoho.android.usbserial.driver.UsbSerialDriver;
import com.hoho.android.usbserial.driver.UsbSerialPort;
import com.hoho.android.usbserial.driver.UsbSerialProber;
import org.json.JSONArray;
import org.json.JSONException;
import org.json.JSONObject;

import java.io.Closeable;
import java.io.IOException;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashSet;
import java.util.Set;
import java.util.UUID;

// 仅由 Rust 工作线程经 JNI 调用，Activity 不负责转发串口数据。
@Keep
public final class UsbSerial {
    private final Context context;
    private final UsbManager manager;
    private final Set<String> busy = Collections.synchronizedSet(new HashSet<>());

    public UsbSerial(Context context) {
        this.context = context;
        manager = (UsbManager) context.getSystemService(Context.USB_SERVICE);
    }

    public native void install();

    private static String key(UsbSerialPort port) {
        UsbDevice dev = port.getDevice();
        return "USB:" + dev.getVendorId() + ":" + dev.getProductId() + ":" +
                dev.getDeviceId() + ":" + port.getPortNumber();
    }

    // 刷新列表不申请权限。Android 10 以上未授权时不能读序列号。
    public String list() throws JSONException {
        JSONArray ports = new JSONArray();
        if (manager == null) return ports.toString();
        for (UsbSerialDriver driver : UsbSerialProber.getDefaultProber().findAllDrivers(manager)) {
            UsbDevice dev = driver.getDevice();
            String serial = null;
            try {
                if (manager.hasPermission(dev)) serial = dev.getSerialNumber();
            } catch (SecurityException ignored) {
                // 权限可能在枚举时被撤销。
            }
            String product = dev.getProductName();
            for (UsbSerialPort port : driver.getPorts()) {
                ports.put(new JSONObject()
                        .put("device", key(port))
                        .put("port_type", "usb")
                        .put("description", product != null ? product : driver.getClass().getSimpleName())
                        .put("usb_product", product)
                        .put("manufacturer", dev.getManufacturerName())
                        .put("serial_number", serial)
                        .put("vid", dev.getVendorId()).put("pid", dev.getProductId())
                        .put("interface", port.getPortNumber()));
            }
        }
        return ports.toString();
    }

    public Connection prepare(String json) throws JSONException, IOException {
        JSONObject config = new JSONObject(json);
        String name = config.getString("port");
        if (manager == null) throw new IOException("Android 不支持 USB Host");
        for (UsbSerialDriver driver : UsbSerialProber.getDefaultProber().findAllDrivers(manager)) {
            for (UsbSerialPort port : driver.getPorts()) {
                if (key(port).equals(name)) return new Connection(port, config);
            }
        }
        throw new IOException("USB 串口未连接，请确认 OTG 已开启并刷新端口");
    }

    @Keep
    public final class Connection implements Closeable {
        private final UsbSerialPort port;
        private final UsbDevice dev;
        private final JSONObject config;
        private final byte[] buffer = new byte[4096];
        private int offset, length;
        private long lastCheck;
        private boolean reserved;
        private volatile boolean replied;
        private PendingIntent pending;
        private final BroadcastReceiver permission = new BroadcastReceiver() {
            @Override public void onReceive(Context context, Intent intent) {
                // 不信任回传的设备或授权标志。只用作唤醒，重新向系统查询选中的设备。
                replied = true;
            }
        };

        Connection(UsbSerialPort port, JSONObject config) {
            this.port = port;
            this.dev = port.getDevice();
            this.config = config;
        }

        // 每次授权请求都有独立的回调。取消连接时立刻注销，迟到的响应不能打开端口。
        private void requestPermission() {
            String action = context.getPackageName() + ".USB_PERMISSION." + UUID.randomUUID();
            Intent intent = new Intent(action).setPackage(context.getPackageName());
            PendingIntent callback = PendingIntent.getBroadcast(context, 0, intent,
                    PendingIntent.FLAG_IMMUTABLE | PendingIntent.FLAG_ONE_SHOT);
            if (Build.VERSION.SDK_INT >= 33) {
                context.registerReceiver(permission, new IntentFilter(action), Context.RECEIVER_NOT_EXPORTED);
            } else {
                context.registerReceiver(permission, new IntentFilter(action));
            }
            pending = callback;
            manager.requestPermission(dev, callback);
        }

        private void stopWaiting() {
            if (pending != null) {
                pending.cancel();
                pending = null;
                context.unregisterReceiver(permission);
            }
        }

        // 仅连接线程轮询；请求权限时不阻塞主线程或 Rust 取消逻辑。
        public boolean pollOpen() throws IOException, JSONException {
            if (!reserved) {
                reserved = busy.add(key(port));
                if (!reserved) throw new IOException("USB 串口已占用");
            }
            boolean answered = replied;
            if (!manager.hasPermission(dev)) {
                if (answered) throw new IOException("Android USB 串口授权被拒绝");
                if (pending == null) requestPermission();
                return false;
            }
            stopWaiting();
            UsbDeviceConnection connection = manager.openDevice(dev);
            if (connection == null) throw new IOException("无法打开 USB 串口设备");
            try {
                port.open(connection);
            } catch (IOException | RuntimeException e) {
                connection.close();
                throw e;
            }
            String parity = config.getString("parity");
            port.setParameters(config.getInt("baud"), config.getInt("data_bits"),
                    "2".equals(config.getString("stop_bits")) ? UsbSerialPort.STOPBITS_2 : UsbSerialPort.STOPBITS_1,
                    "odd".equals(parity) ? UsbSerialPort.PARITY_ODD :
                            "even".equals(parity) ? UsbSerialPort.PARITY_EVEN : UsbSerialPort.PARITY_NONE);
            String flow = config.getString("flow_control");
            if (!"none".equals(flow)) {
                UsbSerialPort.FlowControl mode = "hardware".equals(flow) ?
                        UsbSerialPort.FlowControl.RTS_CTS : UsbSerialPort.FlowControl.XON_XOFF;
                if (!port.getSupportedFlowControl().contains(mode))
                    throw new IOException("此 USB 串口不支持所选流控");
                port.setFlowControl(mode);
            }
            return true;
        }

        // 一次向驱动读取完整 USB 包。文件传输有时只要 1 字节，余下内容留到下一次。
        public byte[] read(int max) throws IOException {
            if (offset == length) {
                offset = 0;
                length = port.read(buffer, 50);
                if (length == 0 && SystemClock.elapsedRealtime() - lastCheck > 500) {
                    lastCheck = SystemClock.elapsedRealtime();
                    if (!manager.getDeviceList().containsKey(dev.getDeviceName()))
                        throw new IOException("USB 串口设备已拔出");
                }
            }
            int begin = offset;
            offset = Math.min(offset + max, length);
            return Arrays.copyOfRange(buffer, begin, offset);
        }

        public void write(byte[] bytes) throws IOException { port.write(bytes, 1500); }
        public void dtr(boolean on) throws IOException { port.setDTR(on); }
        public void rts(boolean on) throws IOException { port.setRTS(on); }

        @Override public void close() throws IOException {
            try {
                stopWaiting();
                if (port.isOpen()) port.close();
            } finally {
                if (reserved) busy.remove(key(port));
            }
        }
    }
}
