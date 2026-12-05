"""Match the adapter selected by the Windows app in this process's DXGI order."""
import ctypes
from ctypes import wintypes
import uuid


class AdapterDescription(ctypes.Structure):
    _fields_ = [
        ("name", ctypes.c_wchar * 128),
        ("vendor", wintypes.DWORD), ("device", wintypes.DWORD),
        ("subsystem", wintypes.DWORD), ("revision", wintypes.DWORD),
        ("video_memory", ctypes.c_size_t), ("system_memory", ctypes.c_size_t),
        ("shared_memory", ctypes.c_size_t), ("luid", ctypes.c_uint64),
        ("flags", wintypes.DWORD),
    ]


def method(obj, slot, *args):
    table = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    return ctypes.WINFUNCTYPE(ctypes.c_long, ctypes.c_void_p, *args)(table[slot])


def find_adapter(luid):
    # IDXGIFactory1::EnumAdapters1 is the order used by DirectML's explicit
    # device_id option. The default provider can choose a different adapter.
    guid = (ctypes.c_ubyte * 16).from_buffer_copy(
        uuid.UUID("770aae78-f26f-4dba-a829-253c83d1b387").bytes_le
    )
    factory = ctypes.c_void_p()
    if ctypes.windll.dxgi.CreateDXGIFactory1(ctypes.byref(guid), ctypes.byref(factory)):
        raise OSError("CreateDXGIFactory1 failed")
    try:
        enum = method(factory, 12, wintypes.UINT, ctypes.POINTER(ctypes.c_void_p))
        for index in range(64):
            adapter = ctypes.c_void_p()
            result = enum(factory, index, ctypes.byref(adapter))
            if result & 0xffffffff == 0x887a0002:  # DXGI_ERROR_NOT_FOUND
                break
            if result < 0:
                raise OSError(f"EnumAdapters1 failed: {result & 0xffffffff:#x}")
            try:
                desc = AdapterDescription()
                if method(adapter, 10, ctypes.POINTER(AdapterDescription))(adapter, ctypes.byref(desc)):
                    raise OSError("GetDesc1 failed")
                if desc.luid == luid and not desc.flags & 2:
                    return index, desc.name
            finally:
                method(adapter, 2)(adapter)
    finally:
        method(factory, 2)(factory)
    raise ValueError(f"Selected hardware adapter {luid:#x} is unavailable")


class CancelEvent:
    def __init__(self, name):
        self.api = ctypes.WinDLL("kernel32", use_last_error=True)
        self.api.OpenEventW.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.LPCWSTR]
        self.api.OpenEventW.restype = wintypes.HANDLE
        self.api.WaitForSingleObject.argtypes = [wintypes.HANDLE, wintypes.DWORD]
        self.api.WaitForSingleObject.restype = wintypes.DWORD
        self.api.CloseHandle.argtypes = [wintypes.HANDLE]
        self.handle = self.api.OpenEventW(0x00100000, False, name) if name else None
        if name and not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())

    def check(self):
        if self.handle:
            status = self.api.WaitForSingleObject(self.handle, 0)
            if status == 0:
                raise InterruptedError("Page changed")
            if status != 258:  # WAIT_TIMEOUT
                raise ctypes.WinError(ctypes.get_last_error())

    def close(self):
        if self.handle:
            self.api.CloseHandle(self.handle)
