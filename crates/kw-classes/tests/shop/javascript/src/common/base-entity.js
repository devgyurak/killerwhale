export class BaseEntity {
  #id;
  createdAt = new Date();

  isNew() {
    return this.#id === undefined;
  }
}
