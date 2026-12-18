use super::*;

#[test]
fn no_progress_discards_events() {
    let mut sink = NoProgress;
    sink.report(ProgressEvent::Finished);
}

#[test]
fn closures_receive_events() {
    let mut seen = Vec::new();
    {
        let mut sink = |event| seen.push(event);
        sink.report(ProgressEvent::ScanCompleted { files: 2, bytes: 8 });
    }
    assert_eq!(
        seen,
        vec![ProgressEvent::ScanCompleted { files: 2, bytes: 8 }]
    );
}
