const WRITE_CHUNK_BYTES = 64 * 1024;

// Each record is a complete JSON line. Count its UTF-8 bytes once so the
// parent doesn't rescan the growing chunk on every append.
export function createFixtureWriter(write) {
  let chunk = "";
  let chunkBytes = 0;
  let bytes = 0;
  function flush() {
    if (chunkBytes === 0) return;
    write(Buffer.from(chunk, "utf8"));
    chunk = "";
    chunkBytes = 0;
  }
  return {
    append(record) {
      const size = Buffer.byteLength(record, "utf8");
      chunk += record;
      bytes += size;
      chunkBytes += size;
      if (chunkBytes >= WRITE_CHUNK_BYTES) flush();
    },
    flush,
    get bytes() { return bytes; },
  };
}
