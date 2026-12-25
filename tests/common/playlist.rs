//! Builds the playlist files of a Blu-ray.

/// A playlist of video files, as number and seconds, with four chapters in each.
pub fn playlist(parts: &[(u32, u32)]) -> Vec<u8> {
    let settings = [0, 0, 0, 14, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let count = |n: usize| u16::try_from(n).unwrap().to_be_bytes();
    let length = |bytes: &[u8]| u32::try_from(bytes.len()).unwrap().to_be_bytes();
    let mut list = [&[0, 0][..], &count(parts.len()), &[0, 0]].concat();
    let mut marks = count(parts.len() * 4).to_vec();
    for (i, (clip, seconds)) in parts.iter().enumerate() {
        let start = 189_000_000_u32;
        let mut part = format!("{clip:05}M2TS").into_bytes();
        // A hard cut from the part before it.
        part.extend([0, 1, 0]);
        part.extend(start.to_be_bytes());
        part.extend((start + seconds * 45_000).to_be_bytes());
        part.extend([0; 12]);
        // Stands for the languages, which differ from part to part.
        part.extend([u8::try_from(i).unwrap(); 16]);
        list.extend(count(part.len()));
        list.extend(part);
        for chapter in 0..4 {
            marks.extend([0, 1]);
            marks.extend(count(i));
            marks.extend((start + chapter * 150 * 45_000).to_be_bytes());
            marks.extend([0xff, 0xff, 0, 0, 0, 0]);
        }
    }
    let list_at = 40 + u32::try_from(settings.len()).unwrap();
    let marks_at = list_at + 4 + u32::try_from(list.len()).unwrap();
    [
        &b"MPLS0200"[..],
        &list_at.to_be_bytes(),
        &marks_at.to_be_bytes(),
        &[0; 24],
        &settings,
        &length(&list),
        &list,
        &length(&marks),
        &marks,
    ]
    .concat()
}
