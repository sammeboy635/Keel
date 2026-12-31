//! Logs what was measured, so that it can also be read over the network.

use keel_core::prelude::*;

commands! {
    pub enum ResultsCmd {
        1 Show => "Log the results again",
    }
}

events! {
    pub enum ResultsEvent {
        Cmd(ResultsCmd) to self,
        /// Once everything that shows the log has started.
        Begin after 100 ms,
    }
}

pub struct Results {
    pub lines: Vec<String>,
}

impl Component for Results {
    type Event = ResultsEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                ResultsEvent::Begin | ResultsEvent::Cmd(ResultsCmd::Show) => {
                    for line in &self.lines {
                        log!(ctx, HI, "{line}");
                    }
                }
            }
        }
    }
}
