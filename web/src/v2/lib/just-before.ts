import { Component } from 'react';

/** Calls `look` right before React draws, when something in `what` is another one than before, and at no other time: only a class is told then.
 *  For a page that follows its talk. A font or a smaller box makes the talk shorter, and the browser moves the page back to the end by itself. If more is drawn before the page has
 *  heard of that, the end is elsewhere, and it looks as if the reader had moved. */
export class JustBefore extends Component<{ look: () => void; what: readonly unknown[] }> {
  shouldComponentUpdate(next: { what: readonly unknown[] }) { return next.what.some((x, i) => x !== this.props.what[i]); }
  getSnapshotBeforeUpdate() { this.props.look(); return null; }
  componentDidUpdate() { /* React wants it beside the one above. */ }
  render() { return null; }
}
