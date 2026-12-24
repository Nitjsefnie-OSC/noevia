// Every v2 message key, as a type. Type-only imports: nothing here ships. A new area adds one line to each of the two unions.
import type { AuthKey } from './auth/en-GB';
import type { CommonKey } from './common/en-GB';
import type { ShellKey } from './shell/en-GB';
import type { ChatKey } from './chat/en-GB';
import type { SettingsKey } from './settings/en-GB';
import type { AccountKey } from './account/en-GB';
import type { SetupKey } from './setup/en-GB';
import type { ProjectsKey } from './projects/en-GB';
import type { UploadsKey } from './uploads/en-GB';
import type { DiaryKey } from './diary/en-GB';
import type { AgentsKey } from './agents/en-GB';
import type { EngineKey } from './engine/en-GB';
import type { SpacesKey } from './spaces/en-GB';
import type { MfaKey } from './mfa/en-GB';
import type { NovieKey } from './novie/en-GB';

/** Keys of every area. A mistyped key does not compile. */
export type V2Key = AuthKey | CommonKey | ShellKey | ChatKey | SettingsKey | AccountKey | SetupKey | ProjectsKey | UploadsKey | DiaryKey | AgentsKey | EngineKey | SpacesKey | MfaKey | NovieKey;
/** Plural messages are written as `<base>.one` and `<base>.other`; t.plural takes the base. */
export type V2PluralKey = V2Key extends infer K ? (K extends `${infer B}.one` ? B : never) : never;
