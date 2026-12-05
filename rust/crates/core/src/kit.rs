//! The kit: core parts that adapters and engines share, made once per
//! process. The app builds it, hands a clone to each adapter it registers and
//! the same kit to the core. A part a later task builds (the page host, the
//! Website sign-in flow) is set here, in one place for every platform.

use crate::credentials::oauth::SigninTexts;
use crate::credentials::{Credentials, WebsiteSigninFlow};
use crate::transport::PageHost;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct Kit {
    /// Token vault and Website session store.
    pub credentials: Credentials,
    /// The host of hidden pages for the page engine, when one is built.
    pub page_host: Option<Arc<dyn PageHost>>,
    /// The Website sign-in flow, when one is built.
    pub website_signin: Option<Arc<dyn WebsiteSigninFlow>>,
    /// The texts the browser shows when an API sign-in ends. The app sets
    /// them in the interface language; without them the page is blank.
    pub signin_texts: SigninTexts,
}

impl Kit {
    /// The kit of a profile, with no page host and no Website sign-in flow.
    pub fn open(profile: &Path) -> Self {
        Self {
            credentials: Credentials::open(profile),
            page_host: None,
            website_signin: None,
            signin_texts: SigninTexts::default(),
        }
    }
}
