#![warn(clippy::all, clippy::pedantic)]
#![allow(
    clippy::similar_names,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::uninlined_format_args,
    clippy::match_wildcard_for_single_variants,
    clippy::inline_always,
    internal_features
)]
#![feature(
    abi_x86_interrupt,
    iterator_try_reduce,
    core_intrinsics,
    const_trait_impl,
    negative_impls,
    pointer_is_aligned_to
)]
#![no_std]
#![no_main]
extern crate alloc;

use core::sync::atomic::Ordering;

use crate::memory::physical::PhysicalMemoryManager;
use crate::pci::PciConfig;
use crate::sync::{Mutex, MutexTag, OnceLock};
use acpi::{AcpiTables, PlatformInfo};
use alloc::boxed::Box;
use cpu::PerCpu;
use filesystem::devfs::Devfs;
use filesystem::ramdisk::Ramdisk;
use filesystem::vfs::{Filesystem, VirtualFileSystem};
use process::{Process, ProcessTable};
use x86_64::VirtAddr;

#[macro_use]
mod console;
mod acpi_handler;
mod apic;
mod cpu;
mod elf;
mod filesystem;
mod interrupts;
mod memory;
#[allow(dead_code, unused_imports)]
mod panic;
mod pci;
mod process;
mod scheduler;
mod sync;
mod syscalls;
mod utils;

use crate::console::Console;
use alloc::{slice, vec};

use bootloader_api::BootloaderConfig;
use bootloader_api::config::Mapping;

pub const HEAP_START: u64 = 0x_ffff_9000_0000_0000;
pub const KERNEL_STACK_START: u64 = 0xffff_f700_0000_0000;
pub const KERNEL_STACK_SIZE: u64 = 800 * 1024; // 800 Kb
pub const LAPIC_START_VIRT: u64 = 0xffff_8fff_ffff_0000;
pub const IOAPIC_START_VIRT: u64 = 0xffff_a000_0000_0000;

pub static BOOTLOADER_CONFIG: BootloaderConfig = {
    let mut config = BootloaderConfig::new_default();
    config.kernel_stack_size = KERNEL_STACK_SIZE;
    config.mappings.kernel_stack = Mapping::FixedAddress(KERNEL_STACK_START);
    config.mappings.physical_memory = Some(Mapping::FixedAddress(0xffff_e000_0000_0000)); // 16 TiB of RAM ought to be enough for anybody
    config.mappings.kernel_base = Mapping::FixedAddress(0xffff_8000_0000_0000);
    config.mappings.dynamic_range_start = Some(0xffff_8100_0000_0000);
    config.mappings.dynamic_range_end = Some(0xffff_8fff_fffe_ffff);
    config
};

macro_rules! early_log {
    ($console:expr, $($arg:tt)*) => {
            debug_println!("boot: {}", format_args!($($arg)*));
            early_println!($console, "boot: {}", format_args!($($arg)*));
    };
}

#[macro_export]
macro_rules! kernel_log {
    ($($arg:tt)*) => {
        let text = alloc::format!("kernel: {}\n", format_args!($($arg)*));
        debug_println!("{}", text);
        let vfs = $crate::VFS.get().unwrap();
        let root = vfs.root.clone();
        let console = <$crate::filesystem::vfs::VirtualFileSystem as $crate::filesystem::vfs::Filesystem>::traverse_fs(&vfs, root, "/dev/console").unwrap();
        <$crate::filesystem::vfs::VirtualFileSystem as $crate::filesystem::vfs::Filesystem>::write(&vfs, console, 0, text.as_bytes()).unwrap();
    };
}

pub static VFS: OnceLock<VirtualFileSystem> = OnceLock::new();
pub static PMM: OnceLock<Mutex<PhysicalMemoryManager>> = OnceLock::new();

bootloader_api::entry_point!(kernel_main, config = &BOOTLOADER_CONFIG);
fn kernel_main(boot_info: &'static mut bootloader_api::BootInfo) -> ! {
    let framebuffer = boot_info.framebuffer.as_mut().unwrap();
    unsafe { panic::PANIC_FRAMEBUFFER = Some(&raw mut *framebuffer) }

    interrupts::init_idt();

    let physical_offset = boot_info
        .physical_memory_offset
        .into_option()
        .expect("Expected recursive index");

    crate::panic::PHYS_MEM_OFFSET.store(physical_offset, Ordering::SeqCst);
    crate::panic::KERNEL_IMAGE_OFFSET.store(boot_info.kernel_image_offset, Ordering::SeqCst);
    crate::panic::KERNEL_ADDR.store(boot_info.kernel_addr, Ordering::SeqCst);
    crate::panic::KERNEL_LEN.store(boot_info.kernel_len, Ordering::SeqCst);

    // The mapper will create kernel memory mappings, which will be frozen from after first process creation.
    // These mappings will be inherited by all future processes.
    let (mut mapper, pmm) = unsafe { memory::init(physical_offset, &boot_info.memory_regions) };
    PMM.try_init_once(move || {
        Mutex::new(
            pmm,
            MutexTag::Static(concat!("Physical memory manager", file!(), line!())),
        )
    })
    .expect("Only init PMM once");

    unsafe { PerCpu::init_cpu() };

    let mut console = Console::new(framebuffer, &mut mapper);
    early_log!(&mut console, "Console initialised.");

    early_log!(&mut console, "Parsing ACPI tables...");
    let acpi_tables = unsafe {
        AcpiTables::from_rsdp(
            acpi_handler::Handler {
                phys_offset: VirtAddr::new(physical_offset),
            },
            boot_info.rsdp_addr.into_option().unwrap() as usize,
        )
    }
    .unwrap();

    let platform_info = PlatformInfo::new(&acpi_tables).unwrap();
    debug_println!("Parsed ACPI tables: {:#?}", platform_info);

    early_log!(&mut console, "Scanning PCI bus...");
    let mut pci_config = PciConfig::new();
    let devices = pci_config.scan_all_buses();
    early_log!(&mut console, "Devices {:#x?}", devices);

    early_log!(&mut console, "Initialising APIC devices...");

    early_log!(&mut console, "APIC timer initialised.");
    apic::enable(&mut mapper, &platform_info.interrupt_model);
    early_log!(&mut console, "Ramdisk size: {}", boot_info.ramdisk_len);

    early_log!(&mut console, "Initialising VFS...");
    let binary: &[u8] = unsafe {
        slice::from_raw_parts(
            VirtAddr::new(boot_info.ramdisk_addr.into_option().unwrap()).as_ptr(),
            boot_info.ramdisk_len as usize,
        )
    };
    VFS.try_init_once(move || {
        let mut vfs = VirtualFileSystem::new();
        let devfs = Devfs::init(console, 1);
        let ramdisk = unsafe { Ramdisk::from_tar(2, binary) };
        vfs.mount(1, Box::new(devfs), "dev", 0).unwrap();
        vfs.mount(2, Box::new(ramdisk), "bin", 0).unwrap();
        vfs
    })
    .expect("Only init VFS once");
    kernel_log!("VFS initialised");

    kernel_log!("Initialising scheduler");
    scheduler::init();
    kernel_log!("Scheduler initialised.");

    kernel_log!("Creating init process...");
    ProcessTable::init();

    let init_pid = Process::create(mapper);
    kernel_log!("Init process created");

    let vfs = VFS.get().unwrap();
    let inode = vfs.traverse_fs(vfs.root.clone(), "/bin/init").unwrap();

    let mut executable = vec![0; inode.size];

    vfs.read(inode, 0, executable.as_mut_slice()).unwrap();

    {
        let process = ProcessTable::get_by_pid(init_pid).unwrap().clone();

        process
            .lock()
            .execve(executable.as_slice(), &["/init/init", "arg2", "arg3"], &[])
            .unwrap();

        kernel_log!("execve completed.");

        scheduler::enqueue(process.lock().thread.clone());
    }

    kernel_log!("Yielding to scheduler");
    loop {
        scheduler::yield_execution();
    }
}
