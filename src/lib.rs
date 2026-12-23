pub mod batch;
pub mod bounds;
pub mod building;
pub mod codec;
pub mod collision;
pub mod inventory;
mod meta;
pub mod model;
mod packs;
mod placement;
pub mod rsc;
pub mod rsc7;
pub mod texture;
mod textures;
pub mod vehicle;

#[cfg(test)]
mod tests {
    use crate::rsc7::decode;
    #[test]
    fn rejects_wrong_size_or_truncated_stream() {
        let mut file = b"RSC7\x02\0\0\0\0\0\0\x08\0\0\0\0\x03\0".to_vec();
        assert!(decode(&file, 2).is_err());
        file.pop();
        assert!(decode(&file, 2).is_err());
    }
    #[test]
    fn checks_optional_big_endian_adler_trailer() {
        let mut file = b"RSC7\x02\0\0\0\0\0\0\x08\0\0\0\0\x01\0\x02\xff\xfd".to_vec();
        file.resize(21 + 512, 0);
        assert!(decode(&file, 2).is_ok());
        file.extend([2, 0, 0, 1]);
        assert!(decode(&file, 2).is_ok());
        file[536] = 0;
        assert!(decode(&file, 2).is_err());
    }
}
