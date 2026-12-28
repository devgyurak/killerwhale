import React from 'react';
import Line, { Order } from './order';

export class OrderList extends React.Component {
  state = { order: new Order() };
  empty = new Line();

  render() {
    return <ul>{this.props.lines.map((line) => <Row line={line} />)}</ul>;
  }
}

export const Row = ({ line }) => <li>{line.product.name}</li>;
