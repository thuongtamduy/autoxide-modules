#!/usr/bin/env python3
"""Tìm lượt CI đã kiểm ĐỦ và xanh đúng bản mã đang đứng (.github/workflows/ci.yml, job `plan`, khi push `main`).

    scripts/ci-reuse.py --repo <chủ>/<repo>                    xét HEAD, hỏi GitHub bằng `gh api`
    scripts/ci-reuse.py --repo <chủ>/<repo> --commit <commit>  xét một commit khác
    scripts/ci-reuse.py --self-test                            thử quy tắc chọn

Tìm thấy thì in địa chỉ của lượt đó ra stdout, không thì không in gì; lý do ở stderr. Không chắc bất cứ điều gì (GitHub
không trả lời, thiếu trường) thì coi như không tìm thấy: CI chạy đủ.

Một lượt được dùng lại khi có đủ:
- Cùng tree git: từng byte của repo giống hệt, kể cả `ci.yml` và `scripts/`; commit khác (gộp nhiều commit làm một khi
  đưa vào `main`) thì không sao. Nhờ cùng tree, các job của lượt đó chạy đúng
  workflow đang có ở đây, và tên job dưới đây có đúng nghĩa của nó.
- Do push hay chạy tay ở chính repo này. Lượt của PR thì không: nó kiểm merge commit, không phải commit nó ghi.
- Job `full-ok` xanh. Job này chỉ chạy khi `plan` đã chọn mọi crate trên cả hai database và mọi phần đều xanh. Tên các
  shard không đủ làm bằng chứng: lượt chỉ test crate bị đụng cũng có thể có đủ tên shard, mỗi shard ít crate hơn. Lượt
  `main` nhờ dùng lại, hay bỏ qua vì chỉ đổi tài liệu, không có job này nên không làm bằng chứng cho lượt sau.
- Mới trong `MAX_AGE_DAYS` ngày: máy của GitHub và image PostgreSQL không ghim tới từng bản nên đổi dần.
"""

import argparse
import datetime
import json
import pathlib
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
WORKFLOW = ".github/workflows/ci.yml"
PROOF = ("plan", "lint", "full-ok")
MAX_AGE_DAYS = 7


def candidate(run, repo, tree, now):
    """Vì sao lượt này không dùng được, hay `None` nếu chỉ còn phải xem các job của nó."""
    if run["path"].split("@")[0] != WORKFLOW:
        return "another workflow"
    if run["event"] not in ("push", "workflow_dispatch") or run["head_repository"]["full_name"] != repo:
        return "not a push or a manual run of this repository"
    if run["status"] != "completed" or run["conclusion"] != "success":
        return "not green"
    if run["head_commit"]["tree_id"] != tree:
        return "another tree"
    created = datetime.datetime.fromisoformat(run["created_at"].replace("Z", "+00:00"))
    if now - created > datetime.timedelta(days=MAX_AGE_DAYS):
        return f"older than {MAX_AGE_DAYS} days"
    return None


def tested_everything(jobs):
    """Mọi job làm bằng chứng đều có và đều xanh (job bị bỏ qua có `conclusion` là `skipped`)."""
    return all([job["conclusion"] for job in jobs if job["name"] == name] == ["success"] for name in PROOF)


def find(runs, jobs_of, repo, tree, now, log=lambda line: None):
    """Lượt dùng lại được đầu tiên trong `runs`, hay `None`. `jobs_of(id)` trả các job của một lượt."""
    for run in runs:
        reason = candidate(run, repo, tree, now)
        if reason == "another tree":
            continue
        if reason is None and not tested_everything(jobs_of(run["id"])):
            reason = "no proof that it tested everything (job `full-ok`)"
        if reason is None:
            return run
        log(f"run {run['id']} ({run['event']}, {run['head_branch']}): {reason}")
    return None


def decide(fetch, repo, tree, now, log=lambda line: None):
    """Lượt dùng lại được, hay `None`, kể cả khi không hỏi được. `fetch(đường dẫn)` trả JSON của API GitHub."""
    try:
        # 100 lượt xanh mới nhất, mọi nhánh: lượt cần tìm thường vừa xong vài phút trước.
        runs = fetch(f"repos/{repo}/actions/workflows/{pathlib.PurePath(WORKFLOW).name}/runs?status=success&per_page=100")
        return find(runs["workflow_runs"], lambda run: fetch(f"repos/{repo}/actions/runs/{run}/jobs?per_page=100")["jobs"],
                    repo, tree, now, log)
    except (subprocess.SubprocessError, OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        log(f"cannot tell ({type(error).__name__}: {error}), so nothing is reused")
        return None


def gh(path):
    done = subprocess.run(["gh", "api", path], check=True, stdout=subprocess.PIPE, text=True, timeout=60)
    return json.loads(done.stdout)


def self_test():
    now = datetime.datetime(2027, 1, 8, 12, tzinfo=datetime.timezone.utc)
    good = {
        "id": 1, "path": WORKFLOW, "event": "workflow_dispatch", "status": "completed", "conclusion": "success",
        "head_branch": "claude/x", "head_repository": {"full_name": "o/r"}, "head_commit": {"tree_id": "t"},
        "created_at": "2027-01-08T10:00:00Z",
    }
    shards = [{"name": "test (sqlite-rest)", "conclusion": "success"}, {"name": "ci-ok", "conclusion": "success"}]
    full = [{"name": name, "conclusion": "success"} for name in PROOF] + shards

    def reused(run=None, jobs=full):
        return find([{**good, **(run or {})}], lambda _: jobs, "o/r", "t", now) is not None

    def proof(conclusion):
        return [{**job, "conclusion": conclusion} if job["name"] == "full-ok" else job for job in full]

    assert reused()
    assert reused({"event": "push", "head_branch": "main"})
    # Commit khác mà cùng tree (gộp commit khi đưa vào `main`) thì dùng lại được; cùng commit không thay được cho tree.
    assert reused({"head_sha": "0" * 40})
    assert not reused({"head_sha": "HEAD", "head_commit": {"tree_id": "other"}})
    for change in ({"head_commit": {"tree_id": "other"}}, {"conclusion": "failure"}, {"conclusion": "cancelled"},
                   {"status": "in_progress", "conclusion": None}, {"event": "pull_request"}, {"event": "schedule"},
                   {"head_repository": {"full_name": "fork/r"}}, {"path": ".github/workflows/core-libs.yml"},
                   {"created_at": "2027-01-01T10:00:00Z"}):
        assert not reused(change), change
    # Lượt chỉ test crate bị đụng: mọi shard xanh nhưng `full-ok` bị bỏ qua. Lượt trước khi có job này: không có tên đó.
    assert not reused(jobs=proof("skipped"))
    assert not reused(jobs=proof("failure"))
    assert not reused(jobs=proof(None))
    assert not reused(jobs=[job for job in full if job["name"] != "full-ok"])
    # Lượt `main` nhờ dùng lại: chỉ `plan` và `ci-ok` chạy.
    assert not reused(jobs=[{**job, "conclusion": "skipped"} if job["name"] in ("lint", "full-ok") else job for job in full])
    assert not reused(jobs=[])
    # Lượt không dùng được không che mất lượt dùng được phía sau.
    runs = [{**good, "id": 1}, {**good, "id": 2}]
    assert find(runs, lambda run: full if run == 2 else proof("skipped"), "o/r", "t", now)["id"] == 2

    # GitHub không trả lời, trả lời hỏng hay thiếu trường, ở câu hỏi thứ nhất hay thứ hai: không dùng lại.
    def answer(runs, jobs):
        def fetch(path):
            value = jobs if "/jobs" in path else runs
            if isinstance(value, Exception):
                raise value
            return value
        return decide(fetch, "o/r", "t", now)

    assert answer({"workflow_runs": [good]}, {"jobs": full})["id"] == 1
    assert answer({"workflow_runs": []}, {"jobs": full}) is None
    down = subprocess.CalledProcessError(1, "gh")
    for broken in (down, subprocess.TimeoutExpired("gh", 60), FileNotFoundError("gh"), json.JSONDecodeError("x", "", 0),
                   {"message": "Not Found"}, None, []):
        assert answer(broken, {"jobs": full}) is None, broken
        assert answer({"workflow_runs": [good]}, broken) is None, broken
    assert answer({"workflow_runs": [{**good, "head_commit": None}]}, {"jobs": full}) is None
    print("ci-reuse: self-test passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--repo", help="owner/name on GitHub")
    parser.add_argument("--commit", default="HEAD")
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        return self_test()
    if not args.repo:
        parser.error("--repo is required")

    def log(line):
        print(f"ci-reuse: {line}", file=sys.stderr)

    command = ["git", "rev-parse", "--verify", f"{args.commit}^{{tree}}"]
    tree = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()
    run = decide(gh, args.repo, tree, datetime.datetime.now(datetime.timezone.utc), log)
    if run is None:
        log(f"no full green run of tree {tree}")
    else:
        log(f"run {run['id']} tested everything on tree {tree} ({run['head_branch']}, {run['head_sha']})")
        print(run["html_url"])


if __name__ == "__main__":
    main()
