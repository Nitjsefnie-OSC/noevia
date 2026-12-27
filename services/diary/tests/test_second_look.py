"""An answer is looked at a second time before he reads it: what it made up about his day goes out. Made-up words only."""
import logging
import time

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


@pytest.mark.parametrize("said", [500, "No.", "OK, but the answer says he was shouted at, which is not there.", SECOND + " And then it went on and on about his day, the weather, the school and the bus."])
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
