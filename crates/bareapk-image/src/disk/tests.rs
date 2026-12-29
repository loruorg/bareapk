use super::inflate::Inflate;
use super::*;

fn sample(len: usize) -> Vec<u8> {
    (0..len as u32)
        .flat_map(|n| (n.wrapping_mul(2_654_435_761) >> (n % 24)).to_le_bytes())
        .take(len)
        .collect()
}

fn disk(data: Vec<u8>) -> Disk {
    Arc::new(Bytes::from(data))
}

fn put(data: &mut [u8], at: usize, value: &[u8]) {
    data[at..at + value.len()].copy_from_slice(value);
}

#[test]
fn inflate_reads_in_any_order() {
    let data = sample(9 << 20);
    let packed = miniz_oxide::deflate::compress_to_vec(&data, 1);
    let source = Inflate::new(packed.clone().into(), data.len() as u64);
    for at in [8 << 20, 0, 5_000_000, 1 << 20, (4 << 20) - 100, 9_000_000, 3, 7_777_777] {
        let len = 3000.min(data.len() - at);
        assert!(source.read_vec(at as u64, len).unwrap() == data[at..at + len], "at {at}");
    }
    assert!(source.read_vec(0, data.len()).unwrap() == data);
    assert!(source.read_vec(data.len() as u64 - 1, 2).is_err());

    let cut = Inflate::new(packed[..packed.len() / 2].to_vec().into(), data.len() as u64);
    assert!(cut.read_vec(0, 1000).is_ok());
    assert!(cut.read_vec(8 << 20, 1000).unwrap_err().to_string().contains("ends at"));
}

#[test]
fn pieces_join_parts_and_patterns() {
    let mut pieces = Pieces::new(disk(sample(100)));
    pieces.push(10, From::Offset(50)).unwrap();
    pieces.push(6, From::Fill([1, 2, 3, 4])).unwrap();
    pieces.push(5, From::Offset(0)).unwrap();
    let all = [&sample(100)[50..60], &[1, 2, 3, 4, 1, 2], &sample(100)[..5]].concat();
    for from in 0..=all.len() {
        for to in from..=all.len() {
            assert_eq!(pieces.read_vec(from as u64, to - from).unwrap(), all[from..to]);
        }
    }
    assert!(pieces.read_vec(20, 2).is_err());
    assert!(pieces.push(10, From::Offset(95)).is_err());
    assert!(pieces.push(10, From::Offset(u64::MAX)).is_err());
}

#[test]
fn sparse_images() {
    let mut data = Vec::new();
    let raw = sample(8192);
    data.extend(0xed26_ff3a_u32.to_le_bytes());
    data.extend([1, 0, 0, 0, 28, 0, 12, 0]);
    for v in [4096u32, 5, 4, 0] {
        data.extend(v.to_le_bytes());
    }
    let mut chunk = |kind: u16, blocks: u32, body: &[u8]| {
        data.extend(kind.to_le_bytes());
        data.extend([0, 0]);
        data.extend(blocks.to_le_bytes());
        data.extend((12 + body.len() as u32).to_le_bytes());
        data.extend(body);
    };
    chunk(0xcac1, 2, &raw);
    chunk(0xcac3, 1, &[]);
    chunk(0xcac2, 2, &[9, 8, 7, 6]);
    chunk(0xcac4, 0, &[0; 4]);
    let plain = [raw, vec![0; 4096], [9, 8, 7, 6].repeat(2048)].concat();
    assert!(open(disk(data.clone())).unwrap().read_vec(0, plain.len()).unwrap() == plain);
    data[16] = 6;
    assert!(open(disk(data)).is_err());
}

/// A disk with a partition table, a `super` partition and two logical partitions.
#[test]
fn partitions_of_a_disk() {
    let mut data = vec![0; 1 << 20];
    put(&mut data, 512, b"EFI PART");
    put(&mut data, 512 + 72, &2u64.to_le_bytes());
    put(&mut data, 512 + 80, &128u32.to_le_bytes());
    put(&mut data, 512 + 84, &128u32.to_le_bytes());
    let mut entry = |n: usize, name: &str, first: u64, last: u64| {
        let at = 1024 + n * 128;
        put(&mut data, at, &[1; 16]);
        put(&mut data, at + 32, &first.to_le_bytes());
        put(&mut data, at + 40, &last.to_le_bytes());
        for (n, unit) in name.encode_utf16().enumerate() {
            put(&mut data, at + 56 + n * 2, &unit.to_le_bytes());
        }
    };
    entry(0, "vbmeta", 64, 71);
    entry(1, "super", 128, 2047);
    let start = 128 * 512;
    put(&mut data, start + 4096, &0x616c_4467_u32.to_le_bytes());
    let header = start + 12288;
    put(&mut data, header, &0x414c_5030_u32.to_le_bytes());
    put(&mut data, header + 4, &10u16.to_le_bytes());
    put(&mut data, header + 8, &128u32.to_le_bytes());
    put(&mut data, header + 44, &(2 * 52 + 3 * 24u32).to_le_bytes());
    for (n, v) in [0u32, 3, 52, 156, 3, 24].iter().enumerate() {
        put(&mut data, header + 80 + n * 4, &v.to_le_bytes());
    }
    put(&mut data, header + 44, &(3 * 52 + 3 * 24u32).to_le_bytes());
    for (n, (name, first, count)) in
        [("system_a", 0u32, 2u32), ("product_a", 2, 1), ("system_b", 0, 0)].iter().enumerate()
    {
        let at = header + 128 + n * 52;
        put(&mut data, at, name.as_bytes());
        put(&mut data, at + 40, &first.to_le_bytes());
        put(&mut data, at + 44, &count.to_le_bytes());
    }
    for (n, (sectors, sector)) in [(2u64, 200u64), (1, 100), (3, 300)].iter().enumerate() {
        let at = header + 128 + 156 + n * 24;
        put(&mut data, at, &sectors.to_le_bytes());
        put(&mut data, at + 12, &sector.to_le_bytes());
        put(&mut data, start + *sector as usize * 512, &[n as u8 + 1; 1536][..*sectors as usize * 512]);
    }
    let parts = partitions(disk(data.clone())).unwrap();
    let names: Vec<_> = parts.iter().map(|(name, part)| (name.as_str(), part.len())).collect();
    assert_eq!(names, [("vbmeta", 4096), ("system", 1536), ("product", 1536)]);
    let system = parts[1].1.read_vec(0, 1536).unwrap();
    assert!(system[..1024].iter().all(|b| *b == 1) && system[1024..].iter().all(|b| *b == 2));

    for at in (0..header + 512).step_by(3) {
        let mut damaged = data.clone();
        damaged[at] ^= 0xff;
        if let Ok(parts) = partitions(disk(damaged)) {
            for (_, part) in parts {
                let _ = part.read_vec(0, 64);
            }
        }
    }
}
