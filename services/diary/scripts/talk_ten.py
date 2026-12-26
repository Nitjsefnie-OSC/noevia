"""Plays a made-up talk of ten messages against a Diary and shows how it reads. No real diary text is in here, and none is read.

  python3 scripts/talk_ten.py --app http://127.0.0.1:3000 --talk days      through the app, as the page does (sign-in from
      the environment: TALK_USER and TALK_PASSWORD; it writes ten entries into THAT account's Diary: a made-up account only)
  python3 scripts/talk_ten.py --service http://127.0.0.1:8010 --talk why   the service alone (TALK_TOKEN: its bearer)

It prints the talk and the ten saved entries, and counts what the voice is measured by: answers with a question, answers that
end in one, openings used twice, summaries that report instead of saying ("remarked that"). It also prints the time to the
first word and the length of the answers. Exit code 1 when a number is over its measure."""
import argparse
import http.cookiejar
import json
import os
import re
import sys
import time
import urllib.request
import uuid
from datetime import datetime

TALKS = {
    "days": [
        "today was good, I worked all day, but I forgot to eat.",
        "ok made some toast. its 9pm lol",
        "the bridge model finally holds. three weeks for one joint",
        "Marta said I look tired. I said I'm fine. I was kind of annoyed at her for that",
        "I think I was annoyed because shes right",
        "anyway. tomorrow is the visit at my dad's",
        "I always clean the car before I drive there. he never looks at the car",
        "whatever, I like a clean car",
        "cant sleep",
        "ok going to try again. good night",
    ],
    "why": [
        "I turned down the job in Lindau today.",
        "Everyone says I'm crazy, it was a third more money.",
        "But when I read the contract I noticed I was looking for a reason to say no. I read the notice period four times.",
        "And then I thought about the last move. Not the boxes. That I didn't call anybody for two months.",
        "Nobody made me do that, I know. It wasn't the city.",
        "So maybe the job was never the question.",
        "If it had been the same job here I would have taken it in a minute. That's how I know it isn't about the work.",
        "What I don't know is if I'm being careful or just scared.",
        "Ben asked what I would tell him if he was in my place. I said take it. ha.",
        "I still think no was right. But for my reason and not for the one I gave them on the phone.",
    ],
}
REPORTING = re.compile(r"\b(remarked|noticed|noted|observed|asked|suggested|pointed out|reflected|said) (that|on|whether|how)\b|\bthe (assistant|companion|answer)\b", re.I)


class App:
    """The way the page goes: POST /api/chat with save: words-first."""

    def __init__(self, base):
        self.base, jar = base.rstrip("/"), http.cookiejar.CookieJar()
        self.jar, self.opener = jar, urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
        self._post("/api/auth/login/password", {"username": os.environ["TALK_USER"], "password": os.environ["TALK_PASSWORD"]}).read()

    def _post(self, path, body):
        headers = {"Content-Type": "application/json", "Origin": self.base}
        named = {c.name: c.value for c in self.jar}
        token = named.get("__Host-noevia_csrf") or named.get("cowork_csrf")  # the second one without HTTPS
        if token:
            headers["X-CSRF-Token"] = token
        return self.opener.open(urllib.request.Request(self.base + path, json.dumps(body).encode(), headers), timeout=900)

    def send(self, text, now, _history):
        reply = self._post("/api/chat", {"spaceId": "diary", "save": "words-first", "exchangeId": str(uuid.uuid4()),
                                         "entryDay": now.date().isoformat(), "entryTime": now.isoformat(), "message": text})
        said = {"answer": "", "note": None, "first": None, "failed": None}
        for event in events(reply):
            if event["type"] in ("delta", "answer"):
                said["first"] = said["first"] or time.monotonic()
                said["answer"] = event["text"] if event["type"] == "answer" else said["answer"] + event["text"]
            elif event["type"] == "saved" and event["part"] == "summary":
                said["note"] = event["text"]
            elif event["type"].endswith("_failed"):
                said["failed"] = event.get("code")
        return said


class Service:
    """The service alone: its three steps in their order."""

    def __init__(self, base):
        self.base = base.rstrip("/")
        self.talk = []

    def _post(self, path, body):
        headers = {"Content-Type": "application/json"}
        if os.environ.get("TALK_TOKEN"):
            headers["Authorization"] = f"Bearer {os.environ['TALK_TOKEN']}"
        return urllib.request.urlopen(urllib.request.Request(self.base + path, json.dumps(body).encode(), headers), timeout=900)

    def send(self, text, now, history):
        own = {"id": str(uuid.uuid4()), "entryDay": now.date().isoformat(), "entryTime": now.isoformat()}
        json.load(self._post("/api/entries/words", {**own, "text": text}))
        said = {"answer": "", "note": None, "first": None, "failed": None}
        for event in events(self._post("/api/entries/answer", {**own, "text": text, "talk": self.talk[-8:]})):
            if event["type"] in ("delta", "answer"):
                said["first"] = said["first"] or time.monotonic()
            if event["type"] == "diary":
                said["answer"] = event["reply"]
            elif event["type"] == "error":
                said["failed"] = event.get("reason") or event.get("code") or "error"
        if said["answer"]:
            self.talk.append({"id": own["id"], "day": own["entryDay"], "user": text, "assistant": said["answer"]})
            said["note"] = json.load(self._post("/api/entries/summary", {**own, "answer": said["answer"]}))["text"]
        return said


def events(reply):
    for line in reply:
        if line.startswith(b"data: "):
            event = json.loads(line[6:])
            if isinstance(event, dict) and "type" in event:
                yield event


def opening(text):
    return " ".join(re.findall(r"[\w']+", text.lower())[:3])


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    where = parser.add_mutually_exclusive_group(required=True)
    where.add_argument("--app")
    where.add_argument("--service")
    parser.add_argument("--talk", choices=sorted(TALKS), default="days")
    args = parser.parse_args()
    diary = App(args.app) if args.app else Service(args.service)
    history, rows = [], []
    for text in TALKS[args.talk]:
        now, began = datetime.now().astimezone(), time.monotonic()
        said = diary.send(text, now, history)
        rows.append((now, text, said, (said["first"] or time.monotonic()) - began, time.monotonic() - began))
        if said["answer"]:
            history += [{"role": "user", "content": text}, {"role": "assistant", "content": said["answer"]}]
        print(f"\n> {text}\n\n{said['answer'] or '(no answer: %s)' % said['failed']}", flush=True)
    print("\n\n======== the day as it is saved ========")
    for now, text, said, _, _ in rows:
        print(f"\n### {now:%H:%M}\n\n**Me:** {text}\n\n**Assistant:** {said['note'] or '(missing)'}")
    answers = [r[2]["answer"] for r in rows if r[2]["answer"]]
    notes = [r[2]["note"] for r in rows if r[2]["note"]]
    opens = [opening(a) for a in answers]
    measures = [
        ("answers that came", len(answers), 10, None), ("summaries that came", len(notes), 10, None),
        ("answers with a question", sum("?" in a for a in answers), None, 2),
        ("answers that end in a question", sum(a.rstrip().endswith("?") for a in answers), None, 2),
        ("more than one question in an answer", sum(a.count("?") > 1 for a in answers), None, 0),
        ("openings used again", len(opens) - len(set(opens)), None, 0),
        ("summaries that report instead of saying", sum(bool(REPORTING.search(n)) for n in notes), None, 0),
        ("summaries with more than four sentences", sum(len(re.findall(r"[.!?](?:\s|$)", n)) > 4 for n in notes), None, 1),
    ]
    print("\n\n======== measured ========")
    over = False
    for name, value, least, most in measures:
        bad = (least is not None and value < least) or (most is not None and value > most)
        over |= bad
        print(f"{'OVER' if bad else 'ok':5}{name}: {value}" + (f" (at least {least})" if least is not None else f" (at most {most})"))
    if answers:
        firsts = sorted(r[3] for r in rows)
        print(f"     first word after {firsts[len(firsts) // 2]:.1f} s in the middle, {firsts[-1]:.1f} s at worst; whole exchange {sorted(r[4] for r in rows)[len(rows) // 2]:.1f} s in the middle")
        print(f"     answers of {sum(len(a.split()) for a in answers) // len(answers)} words on average, summaries of {sum(len(n.split()) for n in notes) // max(1, len(notes))}")
    return 1 if over else 0


if __name__ == "__main__":
    sys.exit(main())
