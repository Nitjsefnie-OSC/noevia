// The open-source notices shown in Settings > About. Names and licences are facts, not interface words, so they are not translated. The full text of the MIT
// licence of T3 Code is kept as given there: the grouped Settings layout follows the layout of its Settings screens, used under that licence.
export interface Notice { name: string; license: string; holder: string }

export const NOTICES: readonly Notice[] = [
  { name: 'React', license: 'MIT', holder: 'Meta Platforms, Inc. and affiliates' },
  { name: 'Radix UI', license: 'MIT', holder: 'WorkOS' },
  { name: 'Tailwind CSS', license: 'MIT', holder: 'Tailwind Labs, Inc.' },
  { name: 'Lucide', license: 'ISC', holder: 'Lucide Contributors' },
  { name: 'Vaul', license: 'MIT', holder: 'Emil Kowalski' },
  { name: 'KaTeX', license: 'MIT', holder: 'Khan Academy and other contributors' },
  { name: 'Onest', license: 'OFL-1.1', holder: 'The Onest Project Authors' },
  { name: 'Kodchasan', license: 'OFL-1.1', holder: 'The Kodchasan Project Authors' },
  { name: 'SUSE and SUSE Mono', license: 'OFL-1.1', holder: 'The SUSE Project Authors' },
  { name: 'xterm.js', license: 'MIT', holder: 'The xterm.js authors' },
  { name: 'noVNC', license: 'MPL-2.0', holder: 'The noVNC authors' },
  { name: 'SimpleWebAuthn', license: 'MIT', holder: 'Matthew Miller' },
  { name: 'react-resizable-panels', license: 'MIT', holder: 'Brian Vaughn' },
  { name: 'class-variance-authority', license: 'Apache-2.0', holder: 'Joe Bell' },
  { name: 'clsx', license: 'MIT', holder: 'Luke Edwards' },
  { name: 'tailwind-merge', license: 'MIT', holder: 'Dany Castillo' },
];

export const T3_NOTICE = { name: 'T3 Code', license: 'MIT', holder: 'T3 Tools Inc.', year: '2026' };

export const T3_MIT_TEXT = `MIT License

Copyright (c) 2026 T3 Tools Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`;
