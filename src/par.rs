//! Splits an image buffer by rows among short-lived threads. Each row is
//! computed exactly as the single-threaded code did, so results are
//! bit-identical; only the wall time changes.

/// Calls `f(first_row, rows)` on consecutive whole-row chunks of `buf`.
pub fn rows<T: Send>(buf: &mut [T], row_len: usize, f: impl Fn(usize, &mut [T]) + Sync) {
    let count = if row_len == 0 { 0 } else { buf.len() / row_len };
    let threads = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, 16)
        .min(count.max(1));
    if threads <= 1 || count < 32 {
        f(0, buf);
        return;
    }
    let per = count.div_ceil(threads);
    std::thread::scope(|scope| {
        for (i, chunk) in buf.chunks_mut(per * row_len).enumerate() {
            let f = &f;
            scope.spawn(move || f(i * per, chunk));
        }
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_row_once_in_order() {
        let mut buf = vec![0u32; 7 * 1000];
        super::rows(&mut buf, 7, |first, chunk| {
            for (k, row) in chunk.chunks_mut(7).enumerate() {
                row.fill((first + k) as u32);
            }
        });
        for (y, row) in buf.chunks(7).enumerate() {
            assert!(row.iter().all(|&v| v == y as u32));
        }
    }
}
