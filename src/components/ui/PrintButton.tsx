import { motion } from 'framer-motion';
import { Ban, CheckCircle, Loader, Printer, X, XCircle } from 'lucide-react';
import { useTranslation } from 'react-i18next';
import Button from './Button';
import { Status } from '../../types/export';

const STATUS_CLASSES: Partial<Record<Status, string>> = {
  [Status.Exporting]: 'bg-red-500/15! hover:bg-red-500/25! text-red-400 border border-red-500/30',
  [Status.Cancelling]: 'bg-yellow-500/20! text-yellow-400',
  [Status.Success]: 'bg-green-500/70! text-white',
  [Status.Error]: 'bg-red-500/20! text-red-400',
  [Status.Cancelled]: 'bg-yellow-500/20! text-yellow-400',
};

interface PrintButtonProps {
  status: Status;
  canPrint: boolean;
  disabledReason?: string;
  errorMessage?: string;
  onPrint(): void;
  onCancel(): void;
}

/** Small square button next to Export that prints the selected image. */
export default function PrintButton({
  status,
  canPrint,
  disabledReason,
  errorMessage,
  onPrint,
  onCancel,
}: PrintButtonProps) {
  const { t } = useTranslation();
  const isBusy = status === Status.Exporting;
  const disabled = status === Status.Cancelling || (!isBusy && !canPrint);

  const tooltip =
    status === Status.Exporting
      ? `${t('export.print.preparing')} ${t('export.print.clickToCancel')}`
      : status === Status.Cancelling
        ? t('export.status.cancelling')
        : status === Status.Success
          ? t('export.print.sent')
          : status === Status.Error
            ? errorMessage || t('export.print.failed')
            : status === Status.Cancelled
              ? t('export.status.cancelled')
              : disabled && disabledReason
                ? disabledReason
                : t('export.print.button');

  return (
    <motion.div
      whileTap={disabled ? undefined : { scale: 0.95 }}
      transition={{ type: 'spring', stiffness: 400, damping: 17 }}
      className="shrink-0 flex"
      data-tooltip={tooltip}
    >
      <Button
        aria-label={tooltip}
        className={`group h-full w-11 px-0! bg-surface hover:bg-card-active text-text-primary transition-colors disabled:opacity-100! disabled:pointer-events-none ${STATUS_CLASSES[status] ?? ''}`}
        disabled={disabled}
        onClick={isBusy ? onCancel : onPrint}
      >
        {isBusy ? (
          <>
            <Loader size={18} className="animate-spin group-hover:hidden" />
            <X size={18} className="hidden group-hover:block" />
          </>
        ) : status === Status.Cancelling ? (
          <Loader size={18} className="animate-spin" />
        ) : status === Status.Success ? (
          <CheckCircle size={18} />
        ) : status === Status.Error ? (
          <XCircle size={18} />
        ) : status === Status.Cancelled ? (
          <Ban size={18} />
        ) : (
          <Printer size={18} className={disabled ? 'opacity-50' : ''} />
        )}
      </Button>
    </motion.div>
  );
}
