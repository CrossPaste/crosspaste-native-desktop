//! Transport-level wire objects (WebSocket envelope, HTTP error body, mDNS TXT records, the
//! sync info header).

pub mod fail;
pub mod java_url;
pub mod sync_info_header;
pub mod txt_record;
pub mod ws;
