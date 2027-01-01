//! Small RAII wrapper around Windows' built-in HID APIs.
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, HumanInterfaceDevice::*},
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::*, Threading::*},
    },
    core::GUID,
};

pub struct Handle(pub HANDLE);
// Kernel handles support cross-thread access; the owner closes them on drop.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

pub fn event() -> Result<Handle, String> {
    let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
    if handle.is_null() {
        Err(last_error("CreateEvent"))
    } else {
        Ok(Handle(handle))
    }
}

fn last_error(action: &str) -> String {
    format!("{action}: {}", std::io::Error::last_os_error())
}

pub struct Device {
    pub path: Vec<u16>,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub input_len: u16,
    pub output_len: u16,
    pub feature_len: u16,
    pub product: String,
}

pub fn enumerate() -> Result<Vec<Device>, String> {
    unsafe {
        let mut guid: GUID = zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(
            &guid,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == INVALID_HANDLE_VALUE as isize {
            return Err(last_error("SetupDiGetClassDevs"));
        }
        struct DeviceSet(HDEVINFO);
        impl Drop for DeviceSet {
            fn drop(&mut self) {
                unsafe {
                    SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
        let _set_guard = DeviceSet(set);
        let mut result = Vec::new();
        let mut index = 0;
        loop {
            let mut interface: SP_DEVICE_INTERFACE_DATA = zeroed();
            interface.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, null(), &guid, index, &mut interface) == 0 {
                if GetLastError() == ERROR_NO_MORE_ITEMS {
                    break;
                }
                return Err(last_error("SetupDiEnumDeviceInterfaces"));
            }
            index += 1;
            let mut bytes = 0;
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &interface,
                null_mut(),
                0,
                &mut bytes,
                null_mut(),
            );
            if bytes < 6 {
                continue;
            }
            // Allocate aligned storage because the variable-size structure contains a DWORD.
            let mut storage = vec![0u64; (bytes as usize).div_ceil(8)];
            let detail = storage.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &interface,
                detail,
                bytes,
                null_mut(),
                null_mut(),
            ) == 0
            {
                continue;
            }
            let path_ptr = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let capacity = (bytes as usize - 4) / 2;
            let raw = std::slice::from_raw_parts(path_ptr, capacity);
            let len = raw.iter().position(|v| *v == 0).unwrap_or(raw.len());
            let mut path = raw[..len].to_vec();
            path.push(0);
            let file = CreateFileW(
                path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            );
            if file == INVALID_HANDLE_VALUE {
                continue;
            }
            let file = Handle(file);
            let mut attributes: HIDD_ATTRIBUTES = zeroed();
            attributes.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
            if !HidD_GetAttributes(file.0, &mut attributes) {
                continue;
            }
            let mut data = 0isize;
            if !HidD_GetPreparsedData(file.0, &mut data) {
                continue;
            }
            let mut caps: HIDP_CAPS = zeroed();
            let status = HidP_GetCaps(data, &mut caps);
            HidD_FreePreparsedData(data);
            if status != HIDP_STATUS_SUCCESS {
                continue;
            }
            let mut name = [0u16; 128];
            HidD_GetProductString(
                file.0,
                name.as_mut_ptr() as *mut c_void,
                (name.len() * 2) as u32,
            );
            result.push(Device {
                path,
                vendor_id: attributes.VendorID,
                product_id: attributes.ProductID,
                usage_page: caps.UsagePage,
                usage: caps.Usage,
                input_len: caps.InputReportByteLength,
                output_len: caps.OutputReportByteLength,
                feature_len: caps.FeatureReportByteLength,
                product: String::from_utf16_lossy(
                    &name[..name.iter().position(|v| *v == 0).unwrap_or(name.len())],
                ),
            });
        }
        Ok(result)
    }
}

pub struct Session {
    file: Handle,
    read_event: Handle,
    read: Box<OVERLAPPED>,
    buffer: Box<[u8]>,
    pending: bool,
    output_len: usize,
}

impl Session {
    pub fn open(device: &Device) -> Result<Self, String> {
        let file = unsafe {
            CreateFileW(
                device.path.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        };
        if file == INVALID_HANDLE_VALUE {
            return Err(last_error("打开鼠标状态接口"));
        }
        let file = Handle(file);
        let read_event = event()?;
        let mut read: Box<OVERLAPPED> = Box::new(unsafe { zeroed() });
        read.hEvent = read_event.0;
        let mut session = Self {
            file,
            read_event,
            read,
            buffer: vec![0u8; device.input_len as usize].into_boxed_slice(),
            pending: false,
            output_len: device.output_len as usize,
        };
        session.start_read()?;
        Ok(session)
    }

    fn start_read(&mut self) -> Result<(), String> {
        unsafe {
            ResetEvent(self.read_event.0);
            let done = ReadFile(
                self.file.0,
                self.buffer.as_mut_ptr(),
                self.buffer.len() as u32,
                null_mut(),
                &mut *self.read,
            );
            if done == 0 && GetLastError() != ERROR_IO_PENDING {
                return Err(last_error("读取鼠标状态"));
            }
            self.pending = true;
            if done != 0 {
                SetEvent(self.read_event.0);
            }
            Ok(())
        }
    }

    pub fn input_event(&self) -> HANDLE {
        self.read_event.0
    }

    pub fn take_report(&mut self) -> Result<Vec<u8>, String> {
        let mut bytes = 0;
        if unsafe { GetOverlappedResult(self.file.0, &*self.read, &mut bytes, 0) } == 0 {
            return Err(last_error("接收鼠标状态"));
        }
        self.pending = false;
        let report = self.buffer[..bytes as usize].to_vec();
        self.start_read()?;
        Ok(report)
    }

    pub fn write_report(&self, report_id: u8, payload: &[u8]) -> Result<(), String> {
        if payload.len() + 1 > self.output_len {
            return Err("HID output report too large".into());
        }
        let mut bytes = vec![0u8; self.output_len];
        bytes[0] = report_id;
        bytes[1..payload.len() + 1].copy_from_slice(payload);
        let event = event()?;
        let mut operation: OVERLAPPED = unsafe { zeroed() };
        operation.hEvent = event.0;
        unsafe {
            let result = WriteFile(
                self.file.0,
                bytes.as_ptr(),
                bytes.len() as u32,
                null_mut(),
                &mut operation,
            );
            if result == 0 {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(last_error("发送状态查询"));
                }
                if WaitForSingleObject(event.0, 1000) != WAIT_OBJECT_0 {
                    CancelIoEx(self.file.0, &operation);
                    let mut transferred = 0;
                    GetOverlappedResult(self.file.0, &operation, &mut transferred, 1);
                    return Err("鼠标状态查询超时".into());
                }
            }
            let mut transferred = 0;
            if GetOverlappedResult(self.file.0, &operation, &mut transferred, 0) == 0 {
                return Err(last_error("完成状态查询"));
            }
            if transferred != bytes.len() as u32 {
                return Err("鼠标状态查询不完整".into());
            }
        }
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if self.pending {
            unsafe {
                CancelIoEx(self.file.0, &*self.read);
                let mut bytes = 0;
                // Windows must finish cancellation before the OVERLAPPED and its buffer are freed.
                GetOverlappedResult(self.file.0, &*self.read, &mut bytes, 1);
            }
        }
    }
}
