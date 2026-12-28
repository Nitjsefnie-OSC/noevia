"""An answer is looked at a second time before he reads it: what it made up about his day goes out. Made-up words only."""
import logging
import threading
import time
from datetime import datetime

import pytest

import agent.app as appmod
from tests.test_words_first import diary, model, storage  # noqa: F401

FIRST = "A nine-year-old drew you something after being shouted at, and you kept it. That isn't stupid."
SECOND = "A nine-year-old drew you something, and you kept it. That isn't stupid."


@pytest.fixture
def look(diary, model, monkeypatch, caplog):  # noqa: F811
    monkeypatch.setattr(appmod, "TALK_CHECK_S", 3.0)
    caplog.set_level(logging.INFO)

    class Look:
        asked, second = [], SECOND

        def answer(self, body):
            last = body["messages"][-1]["content"]
            self.asked.append(body["messages"])
            if last.startswith("A note from the app") and "Look at your last answer" in last:
                return self.second(body) if callable(self.second) else self.second
            return FIRST

        def told(self, text="do you think it's stupid that I kept it"):
            xid, _ = diary.words(text)
            events = diary.answer(text, xid)
            return "".join(e["text"] for e in events if e["type"] == "delta"), [e["reply"] for e in events if e["type"] == "diary"], events
    one = Look()
    one.asked, one.caplog = [], caplog
    model.answer = one.answer
    return one


def test_what_it_made_up_is_never_seen(look):
    shown, final, events = look.told()
    assert (shown, final) == (SECOND, [SECOND]) and "shouted" not in str(events)
    first, second = look.asked
    assert second[:len(first)] == first and second[len(first)] == {"role": "assistant", "content": FIRST}, "the engine has read all but the end already"
    assert "something was taken out" in look.caplog.text and "nine-year-old" not in look.caplog.text


@pytest.mark.parametrize("said", ["OK", "ok.", " OK\n"])
def test_a_true_answer_stays_as_it_is(look, said):
    look.second = said
    assert look.told()[:2] == (FIRST, [FIRST])


@pytest.mark.parametrize("said", [500, "No.", "None of these facts are made up, so the answer stays as it is.", "Ein neunjähriges Kind hat dir etwas gezeichnet, und du hast es behalten. Das ist nicht dumm.", "OK, but the answer says he was shouted at, which is not there.", SECOND + " And then it went on and on about his day, the weather, the school and the bus."])
def test_what_is_no_answer_leaves_the_first_one(look, said):
    look.second = said
    assert look.told()[:2] == (FIRST, [FIRST])


def test_it_never_keeps_him_waiting(look, monkeypatch):
    monkeypatch.setattr(appmod, "TALK_CHECK_S", 0.5)
    look.second = lambda body: time.sleep(3) or SECOND
    began = time.monotonic()
    assert look.told()[:2] == (FIRST, [FIRST]) and time.monotonic() - began < 2.5
    assert "not looked at a second time" in look.caplog.text


def test_a_short_answer_is_not_asked_about(look, model):  # noqa: F811
    model.answer = lambda body: look.asked.append(body["messages"]) or "Sleep well."
    assert look.told("night")[1] == ["Sleep well."] and len(look.asked) == 1


def test_switched_off_the_words_come_as_they_are_written(look, monkeypatch):
    monkeypatch.setattr(appmod, "TALK_CHECK_S", 0)
    shown, final, events = look.told()
    assert shown == FIRST and len([e for e in events if e["type"] == "delta"]) > 1 and len(look.asked) == 1


@pytest.mark.parametrize("when", ["thinking", "writing", "second look"])
def test_stop_ends_the_model_call_at_once(diary, model, look, when):  # noqa: F811
    """The engine has one place: what nobody waits for any more must not hold his next message up."""
    from agent.streaming import CallerLeft
    left, long = threading.Event(), "word " * 600
    asked = []

    def answer(body):
        asked.append(body["messages"][-1]["content"].startswith("A note from the app") and "Look at your last answer" in body["messages"][-1]["content"])
        if when == "second look":
            if not asked[-1]:
                return FIRST
            threading.Timer(0.3, left.set).start()
            return long
        threading.Timer(0.3, left.set).start()
        return [long, "done"] if when == "thinking" else long
    model.answer, model.pause = answer, 0.02
    if when == "thinking":
        model.think_pause = 0.02
    xid, _ = diary.words("stop me")
    appmod._reindex_dirty(diary.st)
    began = time.monotonic()
    with pytest.raises(CallerLeft):
        appmod._companion_answer(diary.st, "stop me", [], "legacy", datetime.now().date(), "", lambda event: None, None, talk=True, gone=left.is_set)
    assert time.monotonic() - began < 2.5 and model.gone.wait(3), "the model server's connection was closed"
    assert asked == ([False, True] if when == "second look" else [False])


def test_a_shortened_answer_is_not_looked_at(look, model):  # noqa: F811
    model.answer = lambda body: look.asked.append(1) or (FIRST, "length")
    assert "shouted" in look.told()[1][0] and len(look.asked) == 1


@pytest.mark.parametrize("head", ["Corrected answer:\n\n", "**Corrected answer:** ", "Here is the answer: "])
def test_a_heading_before_the_answer_is_taken_off(look, head):
    look.second = head + SECOND
    assert look.told()[1] == [SECOND]


def test_a_sentence_with_a_colon_is_no_heading(look):
    look.second = "You kept what the nine-year-old drew: that isn't stupid."
    assert look.told()[1] == [look.second]
