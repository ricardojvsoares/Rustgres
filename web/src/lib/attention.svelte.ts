/** The message about something that needs attention, and what it is about. */
export class Attention {
  private text = $state<string | null>(null);
  /**
   * The errors that it tells of, or `undefined` for one that nobody named. There are several when more than one
   * had the same words, such as that Rustgres is not answering.
   */
  causes: readonly (Error | undefined)[] = [];

  get notice(): string | null {
    return this.text;
  }

  set notice(text: string | null) {
    this.say(text);
  }

  /** Shows a message. Who names its `cause` can find out later whether it is still about that alone. */
  say(text: string | null, cause?: Error) {
    this.causes = text === null ? [] : text === this.text ? [...this.causes, cause] : [cause];
    this.text = text;
  }
}
