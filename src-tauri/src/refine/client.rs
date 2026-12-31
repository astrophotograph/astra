//! The Suite's HTTP service (saspro-mcp, `https://saspro.bcc.sh`): a file
//! workspace and tools that run Seti Astro Suite Pro on a machine with a
//! GPU. This is the little of it the refined pass uses.
//!
//! Every request carries the bearer token. Files are named by the caller
//! inside the service's one workspace; tools take those names.

use std::time::Duration;

use serde_json::{json, Value};

/// Why a call to the service did not give what was asked.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// No answer: refused, timed out, or the front door answered for it
    /// (502 to 504). Worth trying again later.
    Unreachable(String),
    /// It runs one job at a time and has one. Worth trying again soon.
    Busy,
    /// It answered and said no, or a job ended badly. The text is the
    /// service's own.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Unreachable(e) => write!(f, "the processing service did not answer: {e}"),
            Error::Busy => write!(f, "the processing service is busy"),
            Error::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// What a job is doing, each time it is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen<'a> {
    /// The service has another job; this one has not started.
    Busy,
    /// `stage` is the service's name for the step in hand of a job of
    /// several ("2/2 sharpen"); `percent` is how far that step is.
    Running {
        stage: Option<&'a str>,
        percent: Option<u8>,
    },
}

/// A job that ran to its end.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Finished {
    pub seconds: f64,
    /// What looked wrong in the output, in the service's words.
    pub warnings: Vec<String>,
}

#[derive(Clone)]
pub struct Client {
    base: String,
    token: String,
    http: reqwest::Client,
    /// How long one job may take in all.
    job_limit: Duration,
    /// How long to keep asking a busy service to take a job.
    busy_limit: Duration,
    busy_pause: Duration,
    /// How long the service holds one question about a running job. Short,
    /// so the step and percent it reports are seen as they change.
    job_poll: Duration,
}

impl Client {
    pub fn new(base: &str, token: &str) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            // One request: a file of a few hundred megabytes, or a job
            // poll the service holds for under a minute
            .timeout(Duration::from_secs(600))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
            token: token.to_string(),
            http,
            job_limit: Duration::from_secs(45 * 60),
            busy_limit: Duration::from_secs(20 * 60),
            busy_pause: Duration::from_secs(5),
            job_poll: Duration::from_secs(3),
        })
    }

    /// For tests: do not wait long for anything.
    #[cfg(test)]
    pub fn impatient(mut self) -> Self {
        self.busy_limit = Duration::from_millis(200);
        self.busy_pause = Duration::from_millis(20);
        self
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<reqwest::Response, Error> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| Error::Unreachable(e.without_url().to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        let said = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str().map(str::to_string)))
            .unwrap_or_else(|| body.chars().take(300).collect());
        if matches!(status.as_u16(), 502..=504) {
            return Err(Error::Unreachable(format!("{status}")));
        }
        if said.starts_with("busy:") {
            return Err(Error::Busy);
        }
        Err(Error::Failed(format!("{status}: {said}")))
    }

    pub async fn put_file(&self, name: &str, bytes: Vec<u8>) -> Result<(), Error> {
        self.send(
            self.http
                .put(format!("{}/files/{name}", self.base))
                .body(bytes),
        )
        .await
        .map(|_| ())
    }

    pub async fn get_file(&self, name: &str) -> Result<Vec<u8>, Error> {
        let response = self
            .send(self.http.get(format!("{}/files/{name}", self.base)))
            .await?;
        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| Error::Unreachable(e.without_url().to_string()))
    }

    /// Remove a file. A file that is not there is not an error.
    pub async fn delete_file(&self, name: &str) -> Result<(), Error> {
        match self
            .send(self.http.delete(format!("{}/files/{name}", self.base)))
            .await
        {
            Ok(_) => Ok(()),
            Err(Error::Failed(e)) if e.starts_with("404") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Call a tool with its arguments; the answer is its result.
    pub async fn tool(&self, name: &str, arguments: Value) -> Result<Value, Error> {
        let response = self
            .send(
                self.http
                    .post(format!("{}/tools/{name}", self.base))
                    .json(&arguments),
            )
            .await?;
        response
            .json::<Value>()
            .await
            .map_err(|e| Error::Unreachable(e.without_url().to_string()))
    }

    /// Start a job with `tool` and wait for its end. A busy service is
    /// asked again until it takes the job or [`Self::busy_limit`] is over.
    /// `seen` is told what the job is doing each time it is asked.
    pub async fn run_job(
        &self,
        tool: &str,
        arguments: Value,
        seen: &(dyn Fn(Seen<'_>) + Send + Sync),
    ) -> Result<Finished, Error> {
        let started = tokio::time::Instant::now();
        let job = loop {
            match self.tool(tool, arguments.clone()).await {
                Err(Error::Busy) if started.elapsed() < self.busy_limit => {
                    seen(Seen::Busy);
                    tokio::time::sleep(self.busy_pause).await;
                }
                other => break other?,
            }
        };
        let id = job
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Failed(format!("{tool} gave no job id")))?
            .to_string();
        let started = tokio::time::Instant::now();
        seen(Seen::Running {
            stage: job.get("stage").and_then(|v| v.as_str()),
            percent: None,
        });
        loop {
            let wait = self.job_poll.as_secs_f64();
            let job = self
                .tool("get_job", json!({ "job_id": id, "wait_seconds": wait }))
                .await?;
            match job.get("state").and_then(|v| v.as_str()) {
                Some("running") | Some("queued") => {
                    seen(Seen::Running {
                        stage: job.get("stage").and_then(|v| v.as_str()),
                        percent: job
                            .get("progress")
                            .and_then(|v| v.as_u64())
                            .map(|p| p.min(100) as u8),
                    });
                    if started.elapsed() > self.job_limit {
                        let _ = self.tool("cancel_job", json!({ "job_id": id })).await;
                        return Err(Error::Failed(format!(
                            "{tool} was still running after {} minutes; stopped",
                            self.job_limit.as_secs() / 60
                        )));
                    }
                }
                Some("succeeded") => {
                    return Ok(Finished {
                        seconds: job.get("seconds").and_then(|v| v.as_f64()).unwrap_or(0.0),
                        warnings: job
                            .get("warnings")
                            .and_then(|v| v.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|w| w.as_str().map(str::to_string))
                                    .collect()
                            })
                            .unwrap_or_default(),
                    });
                }
                state => {
                    let error = job
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("no reason given");
                    return Err(Error::Failed(format!(
                        "{tool} {}: {error}",
                        state.unwrap_or("ended")
                    )));
                }
            }
        }
    }

    /// The colour cameras the Suite's colour calibration knows, by the
    /// names it takes. Read from `spcc_curves`, which answers in prose:
    /// the lines under "One-shot colour cameras", each a name and then
    /// its sensor in brackets.
    pub async fn osc_cameras(&self) -> Result<Vec<String>, Error> {
        let text = self.tool("spcc_curves", json!({})).await?;
        Ok(parse_osc_cameras(text.as_str().unwrap_or("")))
    }
}

fn parse_osc_cameras(text: &str) -> Vec<String> {
    text.lines()
        .skip_while(|l| !l.starts_with("One-shot colour cameras"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| {
            let name = l.split("   [").next().unwrap_or(l).trim();
            (!name.is_empty()).then(|| name.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camera_names_come_out_of_the_prose() {
        let text = "White references (--white-reference):\n  G2V\n\n\
            One-shot colour cameras, DSLRs and smart telescopes (--osc-camera):\n  \
            ZWO ASI2600MC Pro / Duo / Air   [Sony IMX571]\n  \
            ZWO Seestar S30 (UV/IR-cut filter)   [Sony IMX662]\n\n\
            Sensors (--sensor):\n  Sony IMX571\n";
        assert_eq!(
            parse_osc_cameras(text),
            vec![
                "ZWO ASI2600MC Pro / Duo / Air",
                "ZWO Seestar S30 (UV/IR-cut filter)"
            ]
        );
        assert!(parse_osc_cameras("nothing of the kind").is_empty());
    }
}
