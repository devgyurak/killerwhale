<!-- A comment nobody should see -->
<a name="top"></a>
<div align="center">
  <a href="https://example.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/dark.png">
      <img src="docs/light.png" alt="Shop" width="120" height="60">
    </picture>
  </a>

  <h1>Shop</h1>

  <p><strong>The smallest shop</strong> that <em>could</em> possibly work.<br/>Written in Rust.</p>

  [![build](docs/badge.png)](https://example.com/ci) [![license](docs/badge.png)](LICENSE) <img src="docs/badge.png" alt="version">

  <a href="#install">Install</a> •
  <a href="docs/guide.md">Guide</a> •
  <a href="https://example.com">Website</a>
</div>

---

## Install

Press <kbd>Ctrl</kbd> + <kbd>K</kbd>, then type `shop`. H<sub>2</sub>O and E = mc<sup>2</sup>, <mark>marked</mark>, <ins>new</ins>, <del>old</del>.

<details>
<summary><b>From source</b></summary>

You need **Rust**:

```sh
cargo install --path .
```

- one
- two

</details>

<details open>
<summary>Already open</summary>
<p>Inside of a paragraph with <code>code</code>.</p>
</details>

<table>
  <tr>
    <td align="center"><a href="https://example.com/a"><img src="docs/light.png" width="60"><br><sub><b>Ada</b></sub></a></td>
    <td align="center"><img src="docs/light.png" width="60"><br><sub><b>Grace</b></sub></td>
    <td>
      
**Markdown** in a cell

  </td>
  </tr>
  <tr>
    <td colspan="2">Two columns wide</td>
    <td>One</td>
  </tr>
</table>

<img align="right" src="docs/light.png" width="100">

Text beside a picture that stands on the right. It goes on for a while, so that one sees whether it flows around the picture or stays above or below of it.

<dl>
  <dt>Term</dt>
  <dd>What it means</dd>
</dl>

<h3 align="center">Centered heading</h3>

<ul>
  <li>First</li>
  <li>Second with <a href="docs/guide.md">a link</a>
    <ul><li>Deeper</li></ul>
  </li>
</ul>

<blockquote>Quoted in HTML</blockquote>

<pre><code class="language-rust">fn main() {}
</code></pre>

> [!WARNING]
> Mind the <b>gap</b>.

> [!TIP]
> Use a list.

<p align="right"><a href="#top">Back to top</a></p>
