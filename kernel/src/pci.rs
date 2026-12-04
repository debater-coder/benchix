use alloc::{vec, vec::Vec};
use x86_64::instructions::port::Port;

/// Interface to the PCI configuration space
pub struct PciConfig {
    config_address: Port<u32>,
    config_data: Port<u32>,
}

/// Describes a particular PCI Function belonging to a device
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub struct DeviceFunctionInfo {
    pub bus: u8,
    pub slot: u8,
    pub func: u8,
    pub device_id: u16,
    pub vendor_id: u16,
    pub class_code: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub revision_id: u8,
    pub bist: u8,
    pub header_type: u8,
    pub latency_time: u8,
    pub cache_line_size: u8,
}

impl PciConfig {
    pub fn new() -> Self {
        Self {
            config_address: Port::new(0xcf8),
            config_data: Port::new(0xcfc),
        }
    }

    /// Read from PCI configuration space. Only aligned reads permitted.
    pub unsafe fn read(&mut self, bus: u8, slot: u8, func: u8, offset: u8) -> u32 {
        assert_eq!(offset, offset & 0xfc, "PciConfig::read must be aligned");
        let address: u32 = (1u32 << 31)  // Enable bit
            | (u32::from(bus) << 16)
            | (u32::from(slot) << 11)
            | (u32::from(func) << 8)
            | (u32::from(offset));
        unsafe { self.config_address.write(address) };

        unsafe { self.config_data.read() }
    }

    /// Write to PCI configuration space. Only aligned writes permitted.
    pub unsafe fn write(&mut self, bus: u8, slot: u8, func: u8, offset: u8, value: u32) {
        assert_eq!(offset, offset & 0xfc, "PciConfig::write must be aligned");
        let address: u32 = (1u32 << 31)  // Enable bit
            | (u32::from(bus) << 16)
            | (u32::from(slot) << 11)
            | (u32::from(func) << 8)
            | (u32::from(offset) & 0xfc); // 0xfc masks out last two bits to ensure aligned access
        unsafe { self.config_address.write(address) };

        unsafe { self.config_data.write(value) }
    }

    pub fn get_device_function(
        &mut self,
        bus: u8,
        slot: u8,
        func: u8,
    ) -> Option<DeviceFunctionInfo> {
        let reg0 = unsafe { self.read(bus, slot, func, 0) };
        let vendor_id = reg0 as u16;
        if vendor_id == 0xFFFF {
            return None;
        }
        let device_id = (reg0 >> 16) as u16;

        let reg2 = unsafe { self.read(bus, slot, func, 8) };
        let reg3 = unsafe { self.read(bus, slot, func, 12) };

        Some(DeviceFunctionInfo {
            bus,
            slot,
            func,
            device_id,
            vendor_id,
            class_code: (reg2 >> 24) as u8,
            subclass: (reg2 >> 16) as u8,
            prog_if: (reg2 >> 8) as u8,
            revision_id: reg2 as u8,
            bist: (reg3 >> 24) as u8,
            header_type: (reg3 >> 16) as u8,
            latency_time: (reg3 >> 8) as u8,
            cache_line_size: reg3 as u8,
        })
    }

    pub fn scan_all_buses(&mut self) -> Vec<DeviceFunctionInfo> {
        let mut devices = vec![];

        for bus in 0..=255 {
            for slot in 0..32 {
                if let Some(func) = self.get_device_function(bus, slot, 0) {
                    devices.push(func);

                    if func.header_type & 0x80 > 0 {
                        devices.extend(
                            (1..8).filter_map(|func| self.get_device_function(bus, slot, func)),
                        );
                    }
                }
            }
        }

        devices
    }
}
