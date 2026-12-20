#!/usr/bin/env python3
"""Local mock of an OpenAI-compatible inference server with vLLM-style /metrics.

For development without a GPU or a real server:

    python3 scripts/mock_server.py
    cargo run --release -- --url http://127.0.0.1:8000

Everything it serves — metrics, model names, versions and chat completions — is synthetic test
data, not real inference traffic. The gauges move smoothly and every counter, histogram bucket
and sum only grows, so the dashboard's interval math has real deltas to work with. Pass
--api-only to answer 404 on /metrics and exercise the dashboard's API-only mode. Standard
library only.
"""

import argparse
import json
import math
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MODELS = ["example-model", "example-model-mini"]
FINGERPRINT = "vllm-mock-0.34.0-tp8-ep-mock"
MAX_CONCURRENCY = 16.0
KV_CACHE_TOKENS = 262_144.0
NUM_GPU_BLOCKS = 4096.0
BLOCK_SIZE = 64.0
CACHE_DTYPE = "fp8"
PROCESS_RSS_BYTES = 2_397_052_928.0

# name -> (le bounds as written in the exposition, median seconds, log-sigma, obs/sec, period, phase)
HISTOGRAMS = {
    "vllm:time_to_first_token_seconds": (
        ["0.01", "0.02", "0.04", "0.06", "0.08", "0.1", "0.25", "0.5", "0.75", "1.0", "2.5", "5.0"],
        0.28, 0.55, 25.0, 17.0, 0.0,
    ),
    "vllm:inter_token_latency_seconds": (
        ["0.01", "0.025", "0.05", "0.075", "0.1", "0.15", "0.2", "0.3", "0.4", "0.5"],
        0.028, 0.35, 900.0, 13.0, 1.0,
    ),
    "vllm:e2e_request_latency_seconds": (
        ["0.3", "0.5", "0.8", "1.0", "1.5", "2.0", "2.5", "5.0", "10.0", "15.0", "20.0"],
        1.6, 0.70, 6.0, 23.0, 2.0,
    ),
    "vllm:request_queue_time_seconds": (
        ["0.3", "0.5", "0.8", "1.0", "1.5", "2.0", "2.5", "5.0"],
        0.45, 0.50, 6.0, 29.0, 3.0,
    ),
    "vllm:request_prefill_time_seconds": (
        ["0.3", "0.5", "0.8", "1.0", "1.5", "2.0", "2.5", "5.0", "10.0"],
        0.90, 0.55, 6.0, 19.0, 4.0,
    ),
    "vllm:request_decode_time_seconds": (
        ["0.3", "0.5", "0.8", "1.0", "1.5", "2.0", "2.5", "5.0", "10.0", "15.0"],
        2.20, 0.65, 6.0, 21.0, 5.0,
    ),
}

SPEC_DRAFT_TOKENS = 5
SPEC_POSITION_SHARE = [0.86, 0.68, 0.49, 0.31, 0.15]
FINISHED_SHARE = {"stop": 0.78, "length": 0.19, "abort": 0.02, "error": 0.009, "repetition": 0.001}


def lognormal_cdf(x, mu, sigma):
    if x <= 0.0:
        return 0.0
    return 0.5 * (1.0 + math.erf((math.log(x) - mu) / (sigma * math.sqrt(2.0))))


def clamp(value, low, high):
    return max(low, min(high, value))


class State:
    """Synthetic engine state. `advance()` integrates counters up to now and returns gauges."""

    def __init__(self):
        now = time.monotonic()
        self.started = now
        self.last = now
        self.lock = threading.Lock()
        t = 0.0
        self.running = clamp(round(8 + 4.5 * math.sin(t / 5) + 2 * math.sin(t / 1.7 + 1)), 0, MAX_CONCURRENCY)
        self.waiting = clamp(round(2.5 + 3 * math.sin(t / 7 + 0.8) + 1.2 * math.sin(t / 2.1)), 0, 12)
        self.kv_usage = clamp(0.5 + 0.26 * math.sin(t / 11) + 0.07 * math.sin(t / 2.3 + 1), 0.08, 0.97)
        self.prompt_tokens = 1_154_147_913.0
        self.generation_tokens = 71_343_550.0
        self.cached_prompt_tokens = 735_200_064.0
        self.prefix_queries = 1_154_385_510.0
        self.prefix_hits = 735_316_096.0
        self.preemptions = 0.0
        self.cpu_seconds = 9341.8
        self.rejections = {"max_num_queued_reqs": 0.0, "max_num_queued_tokens": 0.0}
        self.finished = {reason: 0.0 for reason in FINISHED_SHARE}
        self.spec_drafts = 20_629_590.0
        self.spec_draft_tokens = 103_147_893.0
        self.spec_accepted = {pos: 5_000_000.0 * (1.0 - 0.2 * pos) for pos in range(SPEC_DRAFT_TOKENS)}
        self.spec_accepted_total = 50_708_175.0
        self.histograms = {}
        for name, (bounds, _median, _sigma, _rate, _period, _phase) in HISTOGRAMS.items():
            self.histograms[name] = {
                "bounds": [float(bound) for bound in bounds],
                "per_bucket": [0.0] * (len(bounds) + 1),
                "sum": 0.0,
            }

    def advance(self):
        with self.lock:
            now = time.monotonic()
            t = now - self.started
            dt = max(0.0, now - self.last)
            self.last = now
            if dt == 0.0:
                return self.gauges(t)

            running = 8 + 4.5 * math.sin(t / 5) + 2 * math.sin(t / 1.7 + 1)
            self.running = clamp(round(running), 0, MAX_CONCURRENCY)
            waiting = 2.5 + 3 * math.sin(t / 7 + 0.8) + 1.2 * math.sin(t / 2.1)
            self.waiting = clamp(round(waiting), 0, 12)
            self.kv_usage = clamp(0.5 + 0.26 * math.sin(t / 11) + 0.07 * math.sin(t / 2.3 + 1), 0.08, 0.97)

            load = self.running / MAX_CONCURRENCY
            prompt_rate = 8000.0 * (0.6 + 0.3 * math.sin(t / 9)) * (0.4 + 0.6 * load + 0.4)
            generation_rate = 2500.0 * (0.6 + 0.25 * math.sin(t / 6 + 1)) * (0.4 + 0.6 * load + 0.4)
            hit_rate = clamp(0.68 + 0.10 * math.sin(t / 15 + 0.5), 0.35, 0.92)
            request_rate = 5.5 + 2.0 * math.sin(t / 8 + 0.3)

            self.prompt_tokens += prompt_rate * dt
            self.generation_tokens += generation_rate * dt
            self.cached_prompt_tokens += prompt_rate * hit_rate * 0.98 * dt
            self.prefix_queries += prompt_rate * dt
            self.prefix_hits += prompt_rate * hit_rate * dt
            self.cpu_seconds += (0.18 + 0.35 * load) * dt
            self.preemptions += max(0.0, 0.35 * math.sin(t / 12 - 0.4)) * dt
            self.rejections["max_num_queued_reqs"] += max(0.0, 0.4 * (load - 0.65)) * dt
            self.rejections["max_num_queued_tokens"] += max(0.0, 0.25 * (load - 0.75)) * dt

            for reason, share in FINISHED_SHARE.items():
                self.finished[reason] += request_rate * share * dt

            draft_rate = 380.0 * (0.85 + 0.15 * math.sin(t / 8 + 2.0))
            self.spec_drafts += draft_rate * dt
            self.spec_draft_tokens += draft_rate * SPEC_DRAFT_TOKENS * dt
            for pos, share in enumerate(SPEC_POSITION_SHARE):
                modulated = clamp(share + 0.04 * math.sin(t / 10 + pos), 0.02, 0.98)
                self.spec_accepted[pos] += draft_rate * modulated * dt
            self.spec_accepted_total = sum(self.spec_accepted.values())

            for name, (_bounds, median, sigma, rate, period, phase) in HISTOGRAMS.items():
                hist = self.histograms[name]
                bounds = hist["bounds"]
                mu = math.log(median * (1.0 + 0.25 * math.sin(t / period + phase)))
                edges = [0.0] + bounds + [float("inf")]
                per_bucket = hist["per_bucket"]
                for index in range(len(per_bucket)):
                    upper = lognormal_cdf(edges[index + 1], mu, sigma)
                    lower = lognormal_cdf(edges[index], mu, sigma)
                    share = max(0.0, upper - lower)
                    per_bucket[index] += rate * dt * share
                hist["sum"] += rate * dt * math.exp(mu + 0.5 * sigma * sigma)

            return self.gauges(t)

    def gauges(self, t):
        return {
            "t": t,
            "running": self.running,
            "waiting": self.waiting,
            "kv_usage": self.kv_usage,
            "process_rss_bytes": PROCESS_RSS_BYTES + 0.12e9 * math.sin(t / 40),
            "cpu_seconds": self.cpu_seconds,
            "prompt_tokens": self.prompt_tokens,
            "generation_tokens": self.generation_tokens,
            "cached_prompt_tokens": self.cached_prompt_tokens,
            "prefix_queries": self.prefix_queries,
            "prefix_hits": self.prefix_hits,
            "preemptions": self.preemptions,
            "rejections": dict(self.rejections),
            "finished": dict(self.finished),
            "spec_drafts": self.spec_drafts,
            "spec_draft_tokens": self.spec_draft_tokens,
            "spec_accepted": dict(self.spec_accepted),
            "spec_accepted_total": self.spec_accepted_total,
            "histograms": {
                name: {
                    "bounds": hist["bounds"],
                    "per_bucket": list(hist["per_bucket"]),
                    "sum": hist["sum"],
                }
                for name, hist in self.histograms.items()
            },
        }

    def render_metrics(self):
        g = self.advance()
        labels = 'engine="0",model_name="example-model"'
        lines = []

        def family(name, kind, help_text, samples):
            lines.append(f"# HELP {name} {help_text}")
            lines.append(f"# TYPE {name} {kind}")
            lines.extend(samples)

        family("python_info", "gauge", "Python platform information.", [
            'python_info{implementation="CPython",major="3",minor="12",version="3.12.0"} 1.0',
        ])
        family("process_resident_memory_bytes", "gauge", "Resident memory size in bytes.", [
            f"process_resident_memory_bytes {g['process_rss_bytes']:.6f}",
        ])
        family("process_cpu_seconds_total", "counter", "Total user and system CPU time spent in seconds.", [
            f"process_cpu_seconds_total {g['cpu_seconds']:.6f}",
        ])
        family("vllm:num_requests_running", "gauge", "Number of requests in model execution batches.", [
            f"vllm:num_requests_running{{{labels}}} {g['running']:.6f}",
        ])
        family("vllm:num_requests_waiting", "gauge", "Number of requests waiting to be processed.", [
            f"vllm:num_requests_waiting{{{labels}}} {g['waiting']:.6f}",
        ])
        capacity = round(g["waiting"] * 0.55)
        family(
            "vllm:num_requests_waiting_by_reason",
            "gauge",
            "Number of waiting requests by reason.",
            [
                f'vllm:num_requests_waiting_by_reason{{{labels},reason="capacity"}} {capacity:.6f}',
                f'vllm:num_requests_waiting_by_reason{{{labels},reason="deferred"}} {g["waiting"] - capacity:.6f}',
            ],
        )
        family("vllm:engine_sleep_state", "gauge", "Engine sleep state.", [
            f'vllm:engine_sleep_state{{{labels},sleep_state="awake"}} 1.0',
            f'vllm:engine_sleep_state{{{labels},sleep_state="weights_offloaded"}} 0.0',
            f'vllm:engine_sleep_state{{{labels},sleep_state="discard_all"}} 0.0',
        ])
        family("vllm:kv_cache_usage_perc", "gauge", "KV-cache usage. 1 means 100 percent usage.", [
            f"vllm:kv_cache_usage_perc{{{labels}}} {g['kv_usage']:.6f}",
        ])
        family("vllm:prefix_cache_queries_total", "counter", "Prefix cache queried tokens.", [
            f"vllm:prefix_cache_queries_total{{{labels}}} {g['prefix_queries']:.6f}",
        ])
        family("vllm:prefix_cache_hits_total", "counter", "Prefix cache hit tokens.", [
            f"vllm:prefix_cache_hits_total{{{labels}}} {g['prefix_hits']:.6f}",
        ])
        family("vllm:num_preemptions_total", "counter", "Cumulative preemptions from the engine.", [
            f"vllm:num_preemptions_total{{{labels}}} {g['preemptions']:.6f}",
        ])
        family("vllm:prompt_tokens_total", "counter", "Number of prefill tokens processed.", [
            f"vllm:prompt_tokens_total{{{labels}}} {g['prompt_tokens']:.6f}",
        ])
        family("vllm:prompt_tokens_cached_total", "counter", "Number of cached prompt tokens.", [
            f"vllm:prompt_tokens_cached_total{{{labels}}} {g['cached_prompt_tokens']:.6f}",
        ])
        family("vllm:generation_tokens_total", "counter", "Number of generation tokens processed.", [
            f"vllm:generation_tokens_total{{{labels}}} {g['generation_tokens']:.6f}",
        ])
        family(
            "vllm:request_success_total",
            "counter",
            "Count of successfully processed requests.",
            [
                f'vllm:request_success_total{{{labels},finished_reason="{reason}"}} {count:.6f}'
                for reason, count in g["finished"].items()
            ],
        )
        family(
            "vllm:admission_rejections_total",
            "counter",
            "Number of admission attempts rejected by a queue limit, by reason.",
            [
                f'vllm:admission_rejections_total{{model_name="example-model",reason="{reason}"}} {count:.6f}'
                for reason, count in g["rejections"].items()
            ],
        )
        family("vllm:spec_decode_num_drafts_total", "counter", "Number of spec decoding drafts.", [
            f"vllm:spec_decode_num_drafts_total{{{labels}}} {g['spec_drafts']:.6f}",
        ])
        family("vllm:spec_decode_num_draft_tokens_total", "counter", "Number of draft tokens.", [
            f"vllm:spec_decode_num_draft_tokens_total{{{labels}}} {g['spec_draft_tokens']:.6f}",
        ])
        family("vllm:spec_decode_num_accepted_tokens_total", "counter", "Number of accepted tokens.", [
            f"vllm:spec_decode_num_accepted_tokens_total{{{labels}}} {g['spec_accepted_total']:.6f}",
        ])
        family(
            "vllm:spec_decode_num_accepted_tokens_per_pos_total",
            "counter",
            "Accepted tokens per draft position.",
            [
                f'vllm:spec_decode_num_accepted_tokens_per_pos_total{{{labels},position="{pos}"}} {count:.6f}'
                for pos, count in g["spec_accepted"].items()
            ],
        )
        for name, hist in g["histograms"].items():
            samples = []
            cumulative = 0.0
            for index, bound in enumerate(hist["bounds"]):
                cumulative += hist["per_bucket"][index]
                samples.append(f'{name}_bucket{{{labels},le="{bound:g}"}} {cumulative:.6f}')
            cumulative += hist["per_bucket"][-1]
            samples.append(f'{name}_bucket{{{labels},le="+Inf"}} {cumulative:.6f}')
            samples.append(f"{name}_count{{{labels}}} {cumulative:.6f}")
            samples.append(f"{name}_sum{{{labels}}} {hist['sum']:.6f}")
            family(name, "histogram", f"Mock histogram for {name}.", samples)
        family("vllm:cache_config_info", "gauge", "Information of the LLMEngine CacheConfig.", [
            "vllm:cache_config_info{"
            + labels
            + f',block_size="{BLOCK_SIZE:g}",cache_dtype="{CACHE_DTYPE}"'
            + f",enable_prefix_caching=\"True\",kv_cache_max_concurrency=\"{MAX_CONCURRENCY:g}\""
            + f',kv_cache_size_tokens="{KV_CACHE_TOKENS:g}",num_gpu_blocks="{NUM_GPU_BLOCKS:g}"'
            + "} 1.0",
        ])
        return "\n".join(lines) + "\n"


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    server_version = "vllm-telemetry-mock/0.1"
    api_only = False
    state = None
    verbose = False

    def log_message(self, format, *args):
        if self.verbose:
            super().log_message(format, *args)

    def send_json(self, status, payload):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def read_json(self):
        length = int(self.headers.get("Content-Length", "0") or "0")
        try:
            return json.loads(self.rfile.read(length) or b"{}")
        except (ValueError, UnicodeDecodeError):
            return None

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/health":
            self.send_json(200, {"status": "ok"})
        elif path == "/version":
            self.send_json(200, {"version": "0.34.0-mock"})
        elif path == "/v1/models":
            self.send_json(200, {
                "object": "list",
                "data": [
                    {"id": model, "object": "model", "owned_by": "mock"}
                    for model in MODELS
                ],
            })
        elif path == "/metrics":
            if self.api_only:
                self.send_json(404, {"error": "metrics are disabled (--api-only)"})
                return
            body = self.state.render_metrics().encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_json(404, {"error": "not found"})

    def do_POST(self):
        path = self.path.split("?", 1)[0]
        if path != "/v1/chat/completions":
            self.send_json(404, {"error": "not found"})
            return
        request = self.read_json()
        if request is None:
            self.send_json(400, {"error": "invalid JSON body"})
            return
        model = str(request.get("model") or MODELS[0])
        max_tokens = int(request.get("max_tokens") or 16)
        prompt = ""
        for message in request.get("messages") or []:
            if isinstance(message, dict) and message.get("role") == "user":
                prompt = str(message.get("content") or "")
        prompt_tokens = max(1, len(prompt.split()) + 8)

        if not request.get("stream"):
            self.send_json(200, {
                "id": "chatcmpl-mock",
                "object": "chat.completion",
                "created": int(time.time()),
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": {"role": "assistant", "content": "ok"},
                    "finish_reason": "stop",
                }],
                "usage": {
                    "prompt_tokens": prompt_tokens,
                    "completion_tokens": 1,
                    "total_tokens": prompt_tokens + 1,
                },
                "system_fingerprint": FINGERPRINT,
            })
            return

        self.stream_reply(model, prompt, prompt_tokens, max(1, max_tokens))

    def stream_reply(self, model, prompt, prompt_tokens, max_tokens):
        words = ("pong" if "pong" in prompt.lower() else "ok").split()
        pieces = [f" {word}" for word in words] * 16
        tokens = pieces[:max_tokens]
        created = int(time.time())

        def chunk(delta, finish_reason=None, choices=True):
            payload = {
                "id": "chatcmpl-mock",
                "object": "chat.completion.chunk",
                "created": created,
                "model": model,
                "system_fingerprint": FINGERPRINT,
                "choices": [{
                    "index": 0,
                    "delta": delta,
                    "finish_reason": finish_reason,
                }] if choices else [],
            }
            return ("data: " + json.dumps(payload) + "\n\n").encode()

        usage = {
            "id": "chatcmpl-mock",
            "object": "chat.completion.chunk",
            "created": created,
            "model": model,
            "system_fingerprint": FINGERPRINT,
            "choices": [],
            "usage": {
                "prompt_tokens": prompt_tokens,
                "completion_tokens": len(tokens),
                "total_tokens": prompt_tokens + len(tokens),
            },
        }
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Cache-Control", "no-cache")
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()

            def write(data):
                self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
                self.wfile.flush()

            write(chunk({"role": "assistant", "content": ""}))
            time.sleep(0.12)
            for token in tokens:
                write(chunk({"content": token}))
                time.sleep(0.018)
            write(chunk({}, "length" if len(tokens) >= max_tokens else "stop"))
            write(("data: " + json.dumps(usage) + "\n\n").encode())
            write(b"data: [DONE]\n\n")
            self.wfile.write(b"0\r\n\r\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    parser = argparse.ArgumentParser(description="Mock OpenAI-compatible inference server with vLLM-style metrics.")
    parser.add_argument("--host", default="127.0.0.1", help="address to bind (default: 127.0.0.1)")
    parser.add_argument("--port", type=int, default=8000, help="port to listen on (default: 8000)")
    parser.add_argument("--api-only", action="store_true", help="answer 404 on /metrics to exercise API-only mode")
    parser.add_argument("--verbose", action="store_true", help="log each request")
    args = parser.parse_args()

    Handler.api_only = args.api_only
    Handler.state = State()
    Handler.verbose = args.verbose
    server = ThreadingHTTPServer((args.host, args.port), Handler)
    server.daemon_threads = True
    mode = "API-only" if args.api_only else "with /metrics"
    print(f"vllm-telemetry-deck mock server on http://{args.host}:{args.port} ({mode})", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        server.server_close()


if __name__ == "__main__":
    main()
