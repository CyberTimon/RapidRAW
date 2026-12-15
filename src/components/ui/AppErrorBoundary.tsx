import { Component, type ErrorInfo, type ReactNode } from 'react';
import { useTranslation } from 'react-i18next';
import { restoreInterface, type InterfaceScope } from '../../utils/restoreInterface';

interface Props {
  scope: InterfaceScope;
  children: ReactNode;
  onRestore?: (scope: InterfaceScope) => void;
  resetKey?: string | null;
}

const toError = (value: unknown): Error => (value instanceof Error ? value : new Error(String(value)));

interface State {
  error: Error | null;
  componentStack: string;
}

function RecoveryCard({
  scope,
  error,
  componentStack,
  onRestore,
}: {
  scope: InterfaceScope;
  error: Error;
  componentStack: string;
  onRestore: () => void;
}) {
  const { t } = useTranslation();
  return (
    <div
      role="alert"
      data-error-boundary={scope}
      className="flex flex-1 flex-col items-center justify-center gap-3 p-6 min-w-0 min-h-0 h-full overflow-auto bg-bg-secondary text-text-primary rounded-lg"
    >
      <h2 className="text-lg font-semibold">
        {t(`errorBoundary.title.${scope}`, { defaultValue: 'Something went wrong' })}
      </h2>
      <p className="text-sm text-text-secondary max-w-xl text-center">
        {t('errorBoundary.description', {
          defaultValue: 'Your edits are kept. Restore the interface to carry on without restarting.',
        })}
      </p>
      <pre className="text-xs max-w-2xl max-h-48 overflow-auto whitespace-pre-wrap rounded bg-surface p-3 text-text-secondary select-text">
        {error.message}
        {error.stack ? `\n\n${error.stack}` : ''}
        {componentStack}
      </pre>
      <button
        type="button"
        onClick={onRestore}
        className="px-4 py-2 rounded-md bg-accent text-button-text text-sm font-medium"
      >
        {t('errorBoundary.restore', { defaultValue: 'Restore interface' })}
      </button>
    </div>
  );
}

export default class AppErrorBoundary extends Component<Props, State> {
  state: State = { error: null, componentStack: '' };

  static getDerivedStateFromError(error: unknown): Partial<State> {
    return { error: toError(error) };
  }

  componentDidUpdate(prev: Props) {
    if (this.state.error && prev.resetKey !== this.props.resetKey) {
      this.setState({ error: null, componentStack: '' });
    }
  }

  componentDidCatch(thrown: unknown, info: ErrorInfo) {
    const error = toError(thrown);
    const componentStack = info.componentStack ?? '';
    this.setState({ componentStack });
    console.error(`[ErrorBoundary:${this.props.scope}] ${error.message}\n${error.stack ?? ''}${componentStack}`);
  }

  private restore = () => {
    (this.props.onRestore ?? restoreInterface)(this.props.scope);
    this.setState({ error: null, componentStack: '' });
  };

  render() {
    const { error, componentStack } = this.state;
    if (error) {
      return (
        <RecoveryCard scope={this.props.scope} error={error} componentStack={componentStack} onRestore={this.restore} />
      );
    }
    return this.props.children;
  }
}
