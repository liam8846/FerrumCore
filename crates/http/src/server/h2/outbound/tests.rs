use super::*;
use proptest::prelude::*;

proptest! {
    #[test]
    fn only_one_bounded_segment_can_be_held_even_when_the_peer_advertises_more(len in 1usize..=65536) {
        let mut body=Outbound::new(Body::from(vec![7;len]));
        let mut cx=Context::from_waker(std::task::Waker::noop());
        let mut remaining=len;
        while remaining>0{
            prop_assert_eq!(body.size_hint().exact(),Some(remaining as u64));
            let next=Pin::new(&mut body).poll_frame(&mut cx);
            prop_assert!(next.is_ready());
            if let Poll::Ready(Some(Ok(frame)))=next{
                let payload=frame.into_data().expect("本文框架");
                prop_assert_eq!(payload.len(),remaining.min(SEGMENT));
                remaining-=payload.len();
                let held=payload.clone();
                drop(payload);
                prop_assert!(Pin::new(&mut body).poll_frame(&mut cx).is_pending());
                prop_assert!(!body.is_end_stream());
                drop(held);
            } else {
                return Err(TestCaseError::fail("遺失本文框架"));
            }
        }
        prop_assert!(matches!(Pin::new(&mut body).poll_frame(&mut cx), Poll::Ready(None)));
        prop_assert!(body.is_end_stream());
    }
}

#[test]
fn response_requires_an_owned_stream() {
    assert!(Outbound::response(hyper::Response::new(Body::empty())).is_err());
}
