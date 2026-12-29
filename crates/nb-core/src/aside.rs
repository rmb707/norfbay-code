use std::time::Duration;
use tokio::runtime::{Handle, RuntimeFlavor::MultiThread};

/// Runs what can wait for a disk or a server, in the middle of asynchronous work. Everything else that this thread would do goes on
/// in another one meanwhile: one lookup that hung for half a minute once kept all of NB Code from answering.
pub fn aside<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current() {
        Ok(runtime) if runtime.runtime_flavor() == MultiThread => tokio::task::block_in_place(work),
        _ => work(),
    }
}

/// Keeps the runtime listening while one of its threads is stuck in something slow that doesn't step aside. The thread that waits
/// for connections and timers also runs what they bring. If it gets stuck there, the idle ones aren't told to listen instead, and
/// nothing is answered until it is done. Work from outside wakes one of them.
pub fn keep_listening(runtime: Handle) -> std::io::Result<()> {
    let wake = move || {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            runtime.spawn(async {});
        }
    };
    std::thread::Builder::new().name("nb-keep-listening".into()).spawn(wake).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Instant;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// With a single thread, so that nothing else can take over what waits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn others_go_on_while_a_disk_is_waited_for() {
        let (say, heard) = std::sync::mpsc::channel();
        let waits = tokio::spawn(async move {
            tokio::spawn(async move { say.send(()) });
            aside(|| heard.recv_timeout(Duration::from_secs(5)))
        });
        assert!(waits.await.unwrap().is_ok(), "the other one had to wait");
    }

    #[tokio::test]
    async fn it_also_works_where_there_is_no_other_thread() {
        assert_eq!(aside(|| 7), 7);
    }

    /// How long someone waits for an answer when a request before theirs is stuck for two seconds.
    fn waits_behind_a_stuck_one() -> Duration {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
        keep_listening(runtime.handle().clone()).unwrap();
        let listener = runtime.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let address = listener.local_addr().unwrap();
        runtime.spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    while let Ok(asked) = client.read_u8().await {
                        if asked == b's' {
                            std::thread::sleep(Duration::from_secs(2));
                        }
                        client.write_u8(asked).await.unwrap();
                    }
                });
            }
        });
        let [mut stuck, mut other] = [(); 2].map(|()| TcpStream::connect(address).unwrap());
        let ask = |client: &mut TcpStream| {
            client.write_all(b"a").unwrap();
            client.read_exact(&mut [0]).unwrap();
        };
        ask(&mut stuck);
        ask(&mut other);
        // Until all threads are idle.
        std::thread::sleep(Duration::from_millis(100));
        stuck.write_all(b"s").unwrap();
        std::thread::sleep(Duration::from_millis(100));
        let asked = Instant::now();
        ask(&mut other);
        let waited = asked.elapsed();
        runtime.shutdown_background();
        waited
    }

    #[test]
    fn one_that_is_stuck_does_not_keep_the_others_waiting() {
        let waited = waits_behind_a_stuck_one();
        assert!(waited < Duration::from_millis(1500), "{waited:?}");
    }
}
