//! A transport for tests: a closure answers each request, and the requests are kept.

use std::sync::Mutex;

use serde_json::Value;

use super::{Response, Transport, TransportError};
use crate::forge::service::{Endpoint, Request};

type Script = Box<dyn Fn(&Request) -> Result<Value, TransportError> + Sync>;

pub struct Scripted {
    script: Script,
    asked: Mutex<Vec<Request>>,
}

impl Scripted {
    pub fn new(
        script: impl Fn(&Request) -> Result<Value, TransportError> + Sync + 'static,
    ) -> Self {
        Self {
            script: Box::new(script),
            asked: Mutex::default(),
        }
    }

    pub fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }
}

impl Transport for Scripted {
    fn send(&self, request: &Request) -> Result<Response, TransportError> {
        self.asked.lock().unwrap().push(request.clone());
        (self.script)(request).map(|body| Response { body })
    }
}

/// The path of a REST request. A script that expects only REST reads the route from it.
pub fn rest_path(request: &Request) -> &str {
    match &request.endpoint {
        Endpoint::Rest(path) => path,
        Endpoint::Graphql(_) => panic!("expected a REST request"),
    }
}
