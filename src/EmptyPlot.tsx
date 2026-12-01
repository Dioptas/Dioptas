import type { ReactNode } from "react";

export function EmptyPlot({
  variant = "primary",
  icon,
  title,
  description,
  actions,
  note,
  className,
}: {
  variant?: "primary" | "secondary";
  icon?: ReactNode;
  title?: ReactNode;
  description?: ReactNode;
  actions?: ReactNode;
  note?: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={`empty-view empty-plot empty-plot--${variant}${className ? ` ${className}` : ""}`}
    >
      {icon && <div className="empty-plot-icon">{icon}</div>}
      {title && <h3 className="empty-plot-title">{title}</h3>}
      {description && <p className="empty-plot-description">{description}</p>}
      {actions && <div className="empty-plot-actions">{actions}</div>}
      {note && <p className="empty-plot-note">{note}</p>}
    </div>
  );
}
