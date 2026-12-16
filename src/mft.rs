use crate::{
    indexer::{build_paths, FileEntry},
    search::SearchIndex,
    ui::IndexMessage,
};
use std::{io, mem::size_of};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_READ, FILE_SHARE_WRITE,
            OPEN_EXISTING,
        },
        System::IO::DeviceIoControl,
    },
};

const FSCTL_ENUM_USN_DATA: u32 = 0x0009_00b3;
const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
const MAX_USN: i64 = i64::MAX;

#[repr(C)]
#[derive(Default)]
struct NtfsVolumeData {
    volume_serial_number: i64,
    number_sectors: i64,
    total_clusters: i64,
    free_clusters: i64,
    total_reserved_clusters: i64,
    bytes_per_sector: u32,
    bytes_per_cluster: u32,
    bytes_per_file_record_segment: u32,
    clusters_per_file_record_segment: u32,
    mft_valid_data_length: i64,
    mft_start_lcn: i64,
    mft2_start_lcn: i64,
    mft_zone_start: i64,
    mft_zone_end: i64,
}

#[repr(C)]
struct MftEnumData {
    start_file_reference_number: u64,
    low_usn: i64,
    high_usn: i64,
}

pub fn enumerate_all_volumes(sender: crossbeam_channel::Sender<IndexMessage>) {
    let mut all = Vec::new();
    for letter in b'C'..=b'Z' {
        let volume = format!("{}:", letter as char);
        if !volume_is_ready(&volume) {
            continue;
        }
        match enumerate_volume(&volume) {
            Ok(mut entries) => all.append(&mut entries),
            Err(error) => {
                let _ = sender.send(IndexMessage::Error(format!("{volume} {error}")));
            }
        }
        let _ = sender.send(IndexMessage::Progress(all.len()));
    }
    let mut index = SearchIndex::default();
    index.replace(all);
    let _ = sender.send(IndexMessage::Complete(index));
}

fn volume_is_ready(volume: &str) -> bool {
    let root = format!("{volume}\\");
    std::path::Path::new(&root).exists()
}

fn enumerate_volume(volume: &str) -> io::Result<Vec<FileEntry>> {
    let device = format!("\\\\.\\{volume}");
    let wide = device.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }?;
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let result = enumerate_handle(handle, volume);
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

fn enumerate_handle(handle: HANDLE, volume: &str) -> io::Result<Vec<FileEntry>> {
    let mut volume_data = NtfsVolumeData::default();
    let mut volume_data_bytes = 0u32;
    unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_NTFS_VOLUME_DATA,
            None,
            0,
            Some((&mut volume_data as *mut NtfsVolumeData).cast()),
            size_of::<NtfsVolumeData>() as u32,
            Some(&mut volume_data_bytes),
            None,
        )
    }
    .map_err(|_| io::Error::last_os_error())?;
    if volume_data_bytes < size_of::<NtfsVolumeData>() as u32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "NTFS volume data response was truncated",
        ));
    }

    let mut entries = Vec::new();
    let mut start = 0u64;
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let request = MftEnumData {
            start_file_reference_number: start,
            low_usn: 0,
            high_usn: MAX_USN,
        };
        let mut returned = 0u32;
        let success = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                Some((&request as *const MftEnumData).cast()),
                size_of::<MftEnumData>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                buffer.len() as u32,
                Some(&mut returned),
                None,
            )
        };
        if success.is_err() {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(38) {
                break;
            }
            return Err(error);
        }
        let bytes = returned as usize;
        if bytes < 8 {
            break;
        }
        start = u64::from_le_bytes(buffer[0..8].try_into().expect("fixed-width slice"));
        let mut offset = 8usize;
        while offset + 60 <= bytes {
            let record_len = u32::from_le_bytes(
                buffer[offset..offset + 4]
                    .try_into()
                    .expect("fixed-width slice"),
            ) as usize;
            if record_len < 60 || offset + record_len > bytes {
                break;
            }
            let major = u16::from_le_bytes(
                buffer[offset + 4..offset + 6]
                    .try_into()
                    .expect("fixed-width slice"),
            );
            if major == 2 {
                let file_reference = u64::from_le_bytes(
                    buffer[offset + 8..offset + 16]
                        .try_into()
                        .expect("fixed-width slice"),
                );
                let parent_reference = u64::from_le_bytes(
                    buffer[offset + 16..offset + 24]
                        .try_into()
                        .expect("fixed-width slice"),
                );
                let name_length = u16::from_le_bytes(
                    buffer[offset + 56..offset + 58]
                        .try_into()
                        .expect("fixed-width slice"),
                ) as usize;
                let name_offset = u16::from_le_bytes(
                    buffer[offset + 58..offset + 60]
                        .try_into()
                        .expect("fixed-width slice"),
                ) as usize;
                let file_attributes = u32::from_le_bytes(
                    buffer[offset + 52..offset + 56]
                        .try_into()
                        .expect("fixed-width slice"),
                );
                if name_offset + name_length <= record_len && name_length % 2 == 0 {
                    let units = buffer[offset + name_offset..offset + name_offset + name_length]
                        .chunks_exact(2)
                        .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
                        .collect::<Vec<_>>();
                    entries.push(FileEntry {
                        name: String::from_utf16_lossy(&units),
                        path: String::new(),
                        size: None,
                        is_directory: file_attributes & 0x10 != 0,
                        file_reference,
                        parent_reference,
                    });
                }
            }
            offset += record_len;
        }
        if start == u64::MAX || bytes == 8 {
            break;
        }
    }
    Ok(build_paths(entries, volume))
}
