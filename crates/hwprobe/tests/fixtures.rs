use hwprobe::{
    CpuVendor, GpuVendor, Hardware, PciDevice, Signature, block_devices, cpu_vendor, gpu_vendors,
    memory_bytes, partition_table, pci_device, pci_devices, signature,
};

macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("fixtures/", $name))
    };
}

#[test]
fn a_laptop_lists_its_install_medium_and_its_own_disk() {
    let devices = block_devices(fixture!("lsblk-laptop.json")).unwrap();
    let summary: Vec<_> = devices
        .iter()
        .map(|device| {
            (
                device.path.as_deref(),
                device.is_disk(),
                device.size,
                device.rotational,
                device.removable,
                device.transport.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            (
                Some("/dev/sda"),
                true,
                31_914_983_424,
                true,
                true,
                Some("usb")
            ),
            (
                Some("/dev/nvme0n1"),
                true,
                512_110_190_592,
                false,
                false,
                Some("nvme")
            ),
        ]
    );
}

#[test]
fn what_is_inside_a_partition_is_nested_under_it() {
    let devices = block_devices(fixture!("lsblk-laptop.json")).unwrap();
    let encrypted = &devices[1].children[1];
    assert_eq!(encrypted.filesystem.as_deref(), Some("crypto_LUKS"));
    let opened = &encrypted.children[0];
    assert_eq!(
        (
            opened.kind.as_str(),
            opened.path.as_deref(),
            opened.label.as_deref()
        ),
        ("crypt", Some("/dev/mapper/root"), Some("rachi"))
    );
    assert!(opened.children.is_empty());
}

#[test]
fn flags_printed_as_text_by_an_older_lsblk_are_read_too() {
    let devices = block_devices(fixture!("lsblk-old-flags.json")).unwrap();
    let flags: Vec<_> = devices
        .iter()
        .map(|device| (device.name.as_str(), device.rotational, device.removable))
        .collect();
    assert_eq!(flags, [("sdb", true, false), ("sr0", true, true)]);
    assert_eq!(devices[0].path, None);
}

#[test]
fn text_that_is_not_a_listing_is_refused_with_its_source() {
    let error = block_devices("lsblk: /dev/sdz: not a block device").unwrap_err();
    assert_eq!(error.source, "lsblk");
    let error = partition_table("{\"blockdevices\": []}").unwrap_err();
    assert_eq!(error.source, "sfdisk");
}

#[test]
fn a_gpt_table_gives_partitions_with_their_sizes() {
    let table = partition_table(fixture!("sfdisk-gpt.json")).unwrap();
    assert_eq!(
        (table.label.as_str(), table.device.as_str()),
        ("gpt", "/dev/nvme0n1")
    );
    let boot = &table.partitions[0];
    assert_eq!(boot.node, "/dev/nvme0n1p1");
    assert_eq!(boot.kind, "C12A7328-F81F-11D2-BA4B-00A0C93EC93B");
    assert_eq!(boot.name.as_deref(), Some("EFI"));
    assert_eq!(table.partition_bytes(boot), 1 << 30);
    assert_eq!(table.partitions.len(), 2);
}

#[test]
fn a_dos_table_marks_the_bootable_partition() {
    let table = partition_table(fixture!("sfdisk-dos.json")).unwrap();
    assert_eq!(table.label, "dos");
    let bootable: Vec<_> = table
        .partitions
        .iter()
        .map(|partition| (partition.kind.as_str(), partition.bootable))
        .collect();
    assert_eq!(bootable, [("7", true), ("83", false)]);
    assert_eq!(table.partitions[1].uuid, None);
}

#[test]
fn a_signature_is_the_kind_label_and_identifier() {
    assert_eq!(
        signature(fixture!("blkid-luks.export")),
        Signature {
            kind: Some("crypto_LUKS".to_owned()),
            label: Some("rachi-root".to_owned()),
            uuid: Some("3c9d6a1e-5b7f-4e2a-9c80-1d2e3f4a5b6c".to_owned()),
        }
    );
    let boot = signature(fixture!("blkid-vfat.export"));
    assert_eq!(
        (
            boot.kind.as_deref(),
            boot.label.as_deref(),
            boot.uuid.as_deref()
        ),
        (Some("vfat"), Some("EFI"), Some("7A1C-0B5E"))
    );
    assert_eq!(signature(""), Signature::default());
}

#[test]
fn memory_is_the_total_in_bytes() {
    assert_eq!(memory_bytes(fixture!("meminfo")), Some(16_303_428 * 1024));
    assert_eq!(memory_bytes("MemFree: 1 kB\n"), None);
}

#[test]
fn the_processor_maker_is_read_from_the_first_core() {
    assert_eq!(
        cpu_vendor(fixture!("cpuinfo-intel")),
        Some(CpuVendor::Intel)
    );
    assert_eq!(cpu_vendor(fixture!("cpuinfo-amd")), Some(CpuVendor::Amd));
    assert_eq!(cpu_vendor(fixture!("cpuinfo-arm")), None);
}

#[test]
fn a_hybrid_laptop_has_two_display_adapters() {
    let devices = pci_devices(fixture!("lspci-hybrid-laptop.txt"));
    assert_eq!(devices.len(), 7);
    assert_eq!(
        devices[5],
        PciDevice {
            class: 0x0302,
            vendor: 0x10de,
            device: 0x25a2
        }
    );
    assert_eq!(gpu_vendors(&devices), [GpuVendor::Intel, GpuVendor::Nvidia]);
}

#[test]
fn two_adapters_of_one_maker_count_once_and_its_sound_card_not_at_all() {
    let devices = pci_devices(fixture!("lspci-amd-desktop.txt"));
    assert_eq!(gpu_vendors(&devices), [GpuVendor::Amd]);
}

#[test]
fn a_virtual_machine_has_no_adapter_that_needs_a_driver_package() {
    let devices = pci_devices(fixture!("lspci-qemu.txt"));
    assert!(devices.iter().any(PciDevice::is_display));
    assert_eq!(gpu_vendors(&devices), []);
}

#[test]
fn a_device_is_read_from_the_file_the_kernel_keeps_for_it() {
    let adapter = pci_device(fixture!("uevent-nvidia")).unwrap();
    assert_eq!(
        adapter,
        PciDevice {
            class: 0x0302,
            vendor: 0x10de,
            device: 0x25a2
        }
    );
    let network = pci_device(fixture!("uevent-ethernet")).unwrap();
    assert!(!network.is_display());
    assert_eq!(pci_device("DRIVER=pcieport\n"), None);
}

#[test]
fn hardware_is_the_processor_and_the_adapters_together() {
    let devices = pci_devices(fixture!("lspci-hybrid-laptop.txt"));
    assert_eq!(
        Hardware::from_parts(fixture!("cpuinfo-intel"), &devices),
        Hardware {
            cpu: Some(CpuVendor::Intel),
            gpus: vec![GpuVendor::Intel, GpuVendor::Nvidia],
        }
    );
    assert_eq!(Hardware::from_parts("", &[]), Hardware::default());
}
