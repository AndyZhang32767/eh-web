# `jcon.lib` — JMComic Protocol Static Runtime Library

`jcon.lib` is the prebuilt Windows (`x86_64-pc-windows-msvc`) static C ABI library providing JMComic protocol headers, AES payload decryption, media path formatting, and scramble segmentation calculation for EH Web.

## License
Redistribution of `jcon.lib` (standalone or linked into binaries) is permitted under [LICENSE](LICENSE). Decompilation, disassembly, or reverse engineering is strictly prohibited.

## Exported C ABI (`jcon`)
- `jcon_default_api_domain(out: *mut u8, cap: usize) -> isize`
- `jcon_user_agent(out: *mut u8, cap: usize) -> isize`
- `jcon_default_scramble_id() -> u64`
- `jcon_endpoint_path(kind: u32, out: *mut u8, cap: usize) -> isize`
- `jcon_build_headers(ts: u64, use_content_secret: u8, token_out: *mut u8, token_cap: usize, param_out: *mut u8, param_cap: usize) -> isize`
- `jcon_decrypt_data(ts: u64, b64_ptr: *const u8, b64_len: usize, out: *mut u8, out_cap: usize) -> isize`
- `jcon_scramble_num(photo_id: u64, filename_ptr: *const u8, filename_len: usize, scramble_id: u64) -> u32`
- `jcon_media_path(kind: u32, id: u64, name_ptr: *const u8, name_len: usize, out: *mut u8, cap: usize) -> isize`
