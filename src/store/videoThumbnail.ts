import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import i18n from 'i18next';
import { Invokes } from '../types/invokes';
import { ProjectThumbnail } from '../types/video';
import { showError } from '../utils/errors';
import { useSettingsStore } from './useSettingsStore';
import { editProject, getVideo, refreshProjectThumbnail, useVideoStore } from './useVideoStore';
import { setClipThumbnail } from './videoClip';
import { renderFrame } from './videoExport';
import { pause } from './videoPlayback';

const setProjectThumbnail = (thumbnail: ProjectThumbnail | null) => {
  const { session } = getVideo();
  if (session?.kind !== 'project') return;
  editProject((project) => ({ ...project, thumbnail }));
  if (!session.draft) refreshProjectThumbnail(session.path);
};

export const useProjectThumbnail = () =>
  useVideoStore((state) => (state.session?.kind === 'project' ? (state.project?.thumbnail ?? null) : null));

export const thumbnailFromFrame = async () => {
  const { project, session } = getVideo();
  if (!project || !session) return;
  if (session.kind === 'clip') {
    setClipThumbnail();
    return;
  }
  pause();
  const { playhead } = getVideo();
  try {
    const path = await invoke<string>(Invokes.VideoProjectThumbnailPath, {
      projectId: project.id,
      keep: project.thumbnail?.frame ? project.thumbnail.path : null,
    });
    await renderFrame(project, playhead, path);
    setProjectThumbnail({ path, frame: true });
  } catch (error) {
    showError('video.thumbnail.failed', error, { retry: () => void thumbnailFromFrame() });
  }
};

export const chooseProjectThumbnail = async () => {
  const types = useSettingsStore.getState().supportedTypes;
  const extensions = [...(types?.nonRaw ?? []), ...(types?.raw ?? [])];
  const selected = await open({
    multiple: false,
    filters:
      extensions.length > 0
        ? [
            {
              name: i18n.t('video.thumbnail.imageFiles'),
              extensions: [...extensions, ...extensions.map((extension) => extension.toUpperCase())],
            },
          ]
        : undefined,
  });
  if (typeof selected !== 'string') return;
  setProjectThumbnail({ path: selected, frame: false });
};

export const resetProjectThumbnail = () => setProjectThumbnail(null);
