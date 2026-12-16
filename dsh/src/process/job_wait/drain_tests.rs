use super::*;
use crate::process::{Process, io::OutputMonitor};
use dsh_types::observed_output::{ObservedOutput, ObservedStream};
use nix::unistd::{getpgrp, write};

#[tokio::test]
async fn stability_split_eof() {
    for stdout_first in [true, false] {
        let mut job = Job::new("split".into(), getpgrp());
        let mut process = Process::new("split".into(), vec![]);
        process.state = ProcessState::Completed(7, None);
        job.set_process(JobProcess::Command(process));
        let observer = ObservedOutput::shared(256);
        let mut writers = Vec::new();
        for stream in [ObservedStream::Stdout, ObservedStream::Stderr] {
            let (r, w) = super::super::io::cloexec_pipe().unwrap();
            job.monitors
                .push(OutputMonitor::new(r, Some(observer.clone()), stream).unwrap());
            writers.push(w);
        }
        let first = writers.remove(usize::from(!stdout_first));
        write(&first, b"first").unwrap();
        drop(first);
        // Only EOF publishes an unterminated fragment. Hold the other
        // writer open until that publication, in either stream order.
        let release = async move {
            loop {
                let snapshot = observer.lock().unwrap().snapshot();
                if (if stdout_first {
                    snapshot.stdout
                } else {
                    snapshot.stderr
                }) == "first"
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
            write(&writers[0], b"last").unwrap();
        };
        time::timeout(Duration::from_secs(2), async {
            let (result, ()) = tokio::join!(drain_completed_output(&mut job), release);
            result.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(
            job.monitors[usize::from(stdout_first)].captured_output,
            b"last"
        );
        assert_eq!(job.final_exit_status(), Some(7));
    }
}

#[tokio::test]
async fn stability_error_still_drains_peer() {
    let (r, w) = super::super::io::cloexec_pipe().unwrap();
    let mut peer = OutputMonitor::new(r, None, ObservedStream::Stderr).unwrap();
    write(&w, b"tail").unwrap();
    drop(w);
    let drains = [
        futures::future::Either::Left(std::future::ready(Err(anyhow::anyhow!("injected")))),
        futures::future::Either::Right(peer.drain_to_eof()),
    ];
    assert!(
        time::timeout(Duration::from_secs(2), drain_all(drains))
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(peer.captured_output, b"tail");
}
