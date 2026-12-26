import { memo, useEffect, useState } from "react";
import { Folder, FolderOpen } from "lucide-react";
import { keyed } from "../key";

export const ProjectIcon = memo(function ProjectIcon({
  iconPath,
  title,
  open = false,
  color,
  size = 16,
  className = "",
}: {
  iconPath?: string | null;
  title?: string;
  open?: boolean;
  color?: string;
  size?: number;
  className?: string;
}) {
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    setFailed(false);
  }, [iconPath]);

  if (iconPath && !failed) {
    const radius = size >= 40 ? "rounded-[13px]" : size >= 22 ? "rounded-[6px]" : "rounded-[4.5px]";
    return (
      <img
        src={keyed(`/api/fs/raw?path=${encodeURIComponent(iconPath)}`)}
        alt={title ? `${title} icon` : "Project icon"}
        width={size}
        height={size}
        style={{ width: size, height: size }}
        onError={() => setFailed(true)}
        data-custom-project-icon="true"
        className={`shrink-0 object-cover ring-1 ring-[var(--border)] shadow-sm ${radius} ${className}`}
      />
    );
  }

  const FolderGlyph = open ? FolderOpen : Folder;
  return (
    <FolderGlyph
      style={{
        width: size,
        height: size,
        ...(color ? { color } : {}),
      }}
      className={`shrink-0 transition-colors ${className}`}
    />
  );
});
