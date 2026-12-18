// Single source of truth for the project name length cap (#398).
import limits from '../../contracts/project-limits.json';

export const PROJECT_NAME_MAX_LENGTH: number = limits.nameMaxLength;
