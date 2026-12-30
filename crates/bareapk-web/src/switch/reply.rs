//! Answers that come in every case. A browser can be missing, or end while somebody waits for it.

use crate::page::Reply;

struct Sure<T, F: FnOnce() -> T>(Option<(Reply<T>, F)>);

impl<T, F: FnOnce() -> T> Drop for Sure<T, F> {
    fn drop(&mut self) {
        if let Some((reply, otherwise)) = self.0.take() {
            reply(otherwise());
        }
    }
}

/// Gives `otherwise` when nobody has called the reply before it goes away.
pub(super) fn sure_or<T: 'static>(
    reply: Reply<T>,
    otherwise: impl FnOnce() -> T + Send + 'static,
) -> Reply<T> {
    let mut sure = Sure(Some((reply, otherwise)));
    Box::new(move |value| {
        if let Some((reply, _)) = sure.0.take() {
            reply(value);
        }
    })
}

pub(super) fn sure<T: Default + 'static>(reply: Reply<T>) -> Reply<T> {
    sure_or(reply, T::default)
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;

    use super::*;

    #[test]
    fn each_question_has_one_answer() {
        let (tell, told) = channel();
        let ask =
            |tell: std::sync::mpsc::Sender<i32>| -> Reply<i32> { Box::new(move |n| tell.send(n).unwrap()) };
        sure(ask(tell.clone()))(7);
        drop(sure(ask(tell.clone())));
        drop(sure_or(ask(tell), || 3));
        assert_eq!(told.iter().collect::<Vec<_>>(), [7, 0, 3]);
    }
}
