//! A transport for tests: a closure answers each request, and the requests are kept.

use std::cell::RefCell;

use serde_json::Value;

use super::{Response, Transport, TransportError};
use crate::forge::service::{Endpoint, Request};

type Script = Box<dyn Fn(&Request) -> Result<Value, TransportError>>;

pub struct Scripted {
    script: Script,
    asked: RefCell<Vec<Request>>,
}

impl Scripted {
    pub fn new(script: impl Fn(&Request) -> Result<Value, TransportError> + 'static) -> Self {
        Self {
            script: Box::new(script),
            asked: RefCell::new(Vec::new()),
        }
    }

    pub fn asked(&self) -> Vec<Request> {
        self.asked.borrow().clone()
    }
}

impl Transport for Scripted {
    fn send(&self, request: &Request) -> Result<Response, TransportError> {
        self.asked.borrow_mut().push(request.clone());
        (self.script)(request).map(|body| Response { body })
    }
}

/// The path of a REST request; a script that only expects REST uses it to read the route.
pub fn rest_path(request: &Request) -> &str {
    match &request.endpoint {
        Endpoint::Rest(path) => path,
        Endpoint::Graphql(_) => panic!("expected a REST request"),
    }
}
