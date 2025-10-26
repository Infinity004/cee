use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::post,
    routing::get,
    Json,
    Router,
};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::process::Command;
use axum::extract::Query;
use redis::Commands;


// Structs for request and response

// Struct for the get request
#[derive(Deserialize)]
struct LanguageQuery {
    id: Option<u32>,
}

// Struct for incoming request body
#[derive(Deserialize, Debug, Clone)]
struct SubmissionRequest {
    source_code: String,
    language_id: u32,
    stdin: String,
    wait: bool,
}

// Struct for outgoing response body
#[derive(Default, Serialize, Debug)]
struct CodeResponse {
    submission_id: u64,
    language_id: u32,
    output: String,
    error_code: u32,
}

// Struct for language configuration
#[derive(Debug, Deserialize, Clone, Serialize)]
struct LanguageConfig {
    name: String,
    language_id: u32,
    source_file: String,
    language_folder: Option<String>,
    compile_cmd: Option<String>,
    run_cmd: String,
}

// Struct to hold shared application state for unique submission IDs and language configs
struct AppState {
    counter: AtomicU64,
    language_configs: Arc<std::collections::HashMap<u32, LanguageConfig>>,
}

// Main function to set up and run the server
#[tokio::main]
async fn main() {
    // Load language configurations from JSON file
    let language_configs_json = std::fs::read_to_string("language_config.json").expect("Failed to read language_config.json");
    let language_configs: Vec<LanguageConfig> = serde_json::from_str(&language_configs_json).expect("Failed to parse language_config.json");

    let language_configs_map: std::collections::HashMap<u32, LanguageConfig> =
        language_configs.into_iter().map(|cfg| (cfg.language_id, cfg)).collect();

    let shared_state = Arc::new(AppState {
        counter: AtomicU64::new(1),
        language_configs: Arc::new(language_configs_map),
    });

    // Build the application router and provide the shared state
    let app = Router::new()
        .route("/get_languages", get(get_languages))
        .route("/get_submission", get(get_submission))
        .route("/submit", post(process_submission))
        .with_state(shared_state);

    // Run the server
    let addr = SocketAddr::from(([0, 0, 0, 0], 2358));
    println!("Server listening on http://{}", addr);
    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

async fn get_languages(
    State(state): State<Arc<AppState>>,
    Query(params): Query<LanguageQuery>,
) -> impl IntoResponse {
    let languages: Vec<LanguageConfig> = if let Some(id) = params.id {
        state.language_configs.get(&id)
            .cloned()
            .into_iter()
            .collect()
    } else {
        state.language_configs.values()
            .cloned()
            .collect()
    };
    (StatusCode::OK, Json(languages))
}

async fn get_submission(
    Query(params): Query<LanguageQuery>,
) -> impl IntoResponse {
    if let Some(id) = params.id {
        let client = redis::Client::open("redis://127.0.0.1/").unwrap();
        let mut con = client.get_connection().unwrap();
        let output: String = con.get(format!("submission:{}", id)).unwrap_or("Submission not found or still processing.".to_string());
        return (StatusCode::OK, Json(CodeResponse {
            submission_id: id as u64,
            language_id: 0,
            output,
            error_code: 0,
        }));
    } else {
        return (StatusCode::BAD_REQUEST, Json(CodeResponse {
            submission_id: 0,
            language_id: 0,
            output: "Missing submission id".to_string(),
            error_code: 1,
        }));
    }
}

async fn process_submission(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<SubmissionRequest>,
) -> impl IntoResponse {

    // Generate a unique submission ID using the atomic counter
    let submission_id = state.counter.fetch_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |x| {
        Some((x + 1) % u64::MAX)
    }).unwrap() + 1;

    // clean isolate box (just in case)
    let mut cleanup_cmd = Command::new("isolate");
    cleanup_cmd.arg(format!("--box-id={}", submission_id));
    cleanup_cmd.arg("--cleanup");
    cleanup_cmd.output().expect("failed to cleanup box");

    // init isolate box
    let mut cmd = Command::new("isolate");
    cmd.arg("--init");
    cmd.arg("-b");
    cmd.arg(format!("{}", submission_id));
    cmd.output().expect("failed to init box");

    let box_path = format!("/var/local/lib/isolate/{}/box", submission_id);


    // Write the submitted source code to a file in the isolate box
    let source_file_path = match payload.language_id {
        // if in language configs language_id, get the source file name
        id if state.language_configs.contains_key(&id) => {
            format!("{}/{}", box_path, state.language_configs.get(&id).unwrap().source_file)
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(CodeResponse {
                    submission_id,
                    language_id: payload.language_id,
                    output: "Unsupported language_id".to_string(),
                    error_code: 1,
                }),
            );
        }
    };


    std::fs::write(&source_file_path, &payload.source_code).expect("failed to write source code to file");


    let error_code = 0;

    if &payload.wait == &false {
        // run compile_run in background using tokio
        let submission_id_bg = submission_id;
        let payload_bg = payload.clone();
        let state_bg = state.clone();
        tokio::spawn(async move {
            // Compile and run using isolate
            let compile_run_output = Command::new("isolate")
                .arg(format!("--box-id={}", submission_id_bg))
                .arg("-s")
                .arg("--stderr-to-stdout")
                .arg("-i")
                .arg("/dev/null")
                .arg("-t")
                .arg("2")
                .arg("-x")
                .arg("0")
                .arg("-w")
                .arg("5")
                .arg("-k")
                .arg("262144")
                .arg("-p50")
                .arg("-f")
                .arg("1048576")
                .arg("-E")
                .arg("HOME=/tmp")
                .arg("-E")
                .arg("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
                .arg("-d")
                .arg("/etc:noexec")
                .arg("-d")
                .arg(match state_bg.language_configs.get(&payload_bg.language_id).unwrap().language_folder.clone() {
                    Some(folder) => format!("{}", folder),
                    _ => "/tmp".to_string(), 
                })
                .arg("--run")
                .arg("--")
                .arg("/bin/bash")
                .arg("-c")
                // if compile_cmd is None, just run the run_cmd
                // if compile_cmd is Some, run compile_cmd && run_cmd
                .arg(match state_bg.language_configs.get(&payload_bg.language_id).unwrap().compile_cmd.clone() {
                    Some(compile_cmd) => format!("{} 2>&1 && {} {} 2>&1", compile_cmd, state_bg.language_configs.get(&payload_bg.language_id).unwrap().run_cmd, &payload_bg.stdin),
                    _ => format!("{} {} 2>&1", state_bg.language_configs.get(&payload_bg.language_id).unwrap().run_cmd, &payload_bg.stdin),
                })
                .output();
            // store result in redis
            if let Ok(compile_run_output) = compile_run_output {
                let output = String::from_utf8_lossy(&compile_run_output.stdout).to_string();
                let client = redis::Client::open("redis://127.0.0.1/").unwrap();
                let mut con = client.get_connection().unwrap();
                let _: () = con.set(format!("submission:{}", submission_id_bg), output).unwrap();
            }
        });
        return (
            StatusCode::OK,
            Json(CodeResponse {
                submission_id,
                language_id: payload.language_id,
                output: "Submission received. Check back later for results.".to_string(),
                error_code: 0,
            }),
        );
    }

    // Compile and run using isolate
    let compile_run_output = Command::new("isolate")
        .arg(format!("--box-id={}", submission_id))
        .arg("-s")
        .arg("--stderr-to-stdout")
        .arg("-i")
        .arg("/dev/null")
        .arg("-t")
        .arg("2")
        .arg("-x")
        .arg("0")
        .arg("-w")
        .arg("5")
        .arg("-k")
        .arg("262144")
        .arg("-p50")
        .arg("-f")
        .arg("1048576")
        .arg("-E")
        .arg("HOME=/tmp")
        .arg("-E")
        .arg("PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .arg("-d")
        .arg("/etc:noexec")
        .arg("-d")
        .arg(match state.language_configs.get(&payload.language_id).unwrap().language_folder.clone() {
            Some(folder) => format!("{}", folder),
            _ => "/tmp".to_string(), 
        })
        .arg("--run")
        .arg("--")
        .arg("/bin/bash")
        .arg("-c")
        // if compile_cmd is None, just run the run_cmd
        // if compile_cmd is Some, run compile_cmd && run_cmd
        .arg(match state.language_configs.get(&payload.language_id).unwrap().compile_cmd.clone() {
            Some(compile_cmd) => format!("{} 2>&1 && {} {} 2>&1", compile_cmd, state.language_configs.get(&payload.language_id).unwrap().run_cmd, &payload.stdin),
            _ => format!("{} {} 2>&1", state.language_configs.get(&payload.language_id).unwrap().run_cmd, &payload.stdin),
        })
        .output()
        .expect("failed to compile Java code {}");

    let output = String::from_utf8_lossy(&compile_run_output.stdout).to_string();

    (
        StatusCode::OK,
        Json(CodeResponse {
            submission_id,
            language_id: payload.language_id,
            output: output,
            error_code: error_code,
        }),
    )
}
