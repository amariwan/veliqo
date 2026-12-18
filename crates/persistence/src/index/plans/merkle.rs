//! Deterministic path treap. Hashes describe stored observations only.
//! All changes run in the same transaction as the corresponding plan writes.
use super::{PlanScope, invalid};
use crate::index::db_error;
use rusqlite::{Connection, OptionalExtension, Statement, params};
use std::io;

type Digest = [u8; 32];
type Link = Option<Vec<u8>>;

const UPSERT_NODE: &str =
    "INSERT INTO content_merkle_nodes(scope,path,leaf,left_path,right_path,hash)
     VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(scope,path) DO UPDATE SET
     leaf=excluded.leaf,left_path=excluded.left_path,right_path=excluded.right_path,hash=excluded.hash";

fn hash(domain: &[u8], parts: &[&[u8]]) -> Digest {
    let mut h = blake3::Hasher::new();
    h.update(domain);
    for part in parts {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part);
    }
    *h.finalize().as_bytes()
}

fn priority(path: &[u8]) -> Digest {
    hash(b"veliqo-treap-priority-v1", &[path])
}

fn leaf(path: &[u8], stamp: &[u8], digest: Option<&[u8]>) -> Digest {
    hash(
        b"veliqo-treap-leaf-v1",
        &[
            path,
            stamp,
            &[u8::from(digest.is_some())],
            digest.unwrap_or_default(),
        ],
    )
}

fn empty() -> Digest {
    hash(b"veliqo-treap-empty-v1", &[])
}

fn node_hash(leaf: &Digest, left: &Digest, right: &Digest) -> Digest {
    hash(b"veliqo-treap-node-v1", &[leaf, left, right])
}

struct Node {
    path: Vec<u8>,
    leaf: Digest,
    left: Link,
    right: Link,
}

struct SpineNode {
    node: Node,
    priority: Digest,
    left_hash: Digest,
}

fn write_node(
    query: &mut Statement<'_>,
    scope: PlanScope,
    node: &Node,
    hash: &Digest,
) -> io::Result<()> {
    query
        .execute(params![
            scope.0.as_slice(),
            node.path,
            node.leaf.as_slice(),
            node.left,
            node.right,
            hash.as_slice()
        ])
        .map_err(db_error)?;
    Ok(())
}

fn finish_node(
    query: &mut Statement<'_>,
    scope: PlanScope,
    mut entry: SpineNode,
    right: Option<(Vec<u8>, Digest)>,
    empty_hash: Digest,
) -> io::Result<(Vec<u8>, Digest)> {
    let right_hash = match right {
        Some((path, hash)) => {
            entry.node.right = Some(path);
            hash
        }
        None => empty_hash,
    };
    let hash = node_hash(&entry.node.leaf, &entry.left_hash, &right_hash);
    write_node(query, scope, &entry.node, &hash)?;
    Ok((entry.node.path, hash))
}

pub(super) struct Tree<'a> {
    db: &'a Connection,
    scope: PlanScope,
    root: Link,
}

fn digest(bytes: Vec<u8>) -> io::Result<Digest> {
    bytes
        .try_into()
        .map_err(|_| invalid("invalid content Merkle hash"))
}

impl<'a> Tree<'a> {
    pub(super) fn open(db: &'a Connection, scope: PlanScope) -> io::Result<Option<Self>> {
        let root: Option<Link> = db
            .query_row(
                "SELECT root_path FROM content_merkle_roots WHERE scope=?1",
                params![scope.0.as_slice()],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        Ok(root.map(|root| Self { db, scope, root }))
    }

    fn load(&self, path: &[u8]) -> io::Result<Node> {
        let mut query = self.db.prepare_cached(
            "SELECT leaf,left_path,right_path FROM content_merkle_nodes WHERE scope=?1 AND path=?2",
        ).map_err(db_error)?;
        let (value, left, right): (Vec<u8>, Link, Link) = query
            .query_row(params![self.scope.0.as_slice(), path], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .map_err(db_error)?;
        Ok(Node {
            path: path.to_vec(),
            leaf: digest(value)?,
            left,
            right,
        })
    }

    fn child_hash(&self, link: &Link) -> io::Result<Digest> {
        match link {
            None => Ok(empty()),
            Some(path) => {
                let mut query = self
                    .db
                    .prepare_cached(
                        "SELECT hash FROM content_merkle_nodes WHERE scope=?1 AND path=?2",
                    )
                    .map_err(db_error)?;
                let bytes = query
                    .query_row(params![self.scope.0.as_slice(), path], |r| r.get(0))
                    .map_err(db_error)?;
                digest(bytes)
            }
        }
    }

    // Hash the canonical treap restricted to [start, end). Whole subtrees
    // inside the range reuse their stored hash; only boundary paths are read.
    fn range_hash(
        &self,
        root: &Link,
        low: Option<&[u8]>,
        high: Option<&[u8]>,
        start: &[u8],
        end: &[u8],
        depth: usize,
    ) -> io::Result<Digest> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        let Some(key) = root else {
            return Ok(empty());
        };
        if low.is_some_and(|bound| bound >= start) && high.is_some_and(|bound| bound <= end) {
            return self.child_hash(root);
        }
        let node = self.load(key)?;
        if key.as_slice() < start {
            return self.range_hash(&node.right, Some(key), high, start, end, depth + 1);
        }
        if key.as_slice() >= end {
            return self.range_hash(&node.left, low, Some(key), start, end, depth + 1);
        }
        let left = self.range_hash(&node.left, low, Some(key), start, end, depth + 1)?;
        let right = self.range_hash(&node.right, Some(key), high, start, end, depth + 1)?;
        Ok(node_hash(&node.leaf, &left, &right))
    }

    pub(super) fn fingerprint_range(&self, start: &[u8], end: &[u8]) -> io::Result<Digest> {
        self.range_hash(&self.root, None, None, start, end, 0)
    }

    fn save(&self, node: &Node) -> io::Result<()> {
        let left = self.child_hash(&node.left)?;
        let right = self.child_hash(&node.right)?;
        let h = node_hash(&node.leaf, &left, &right);
        let mut query = self.db.prepare_cached(UPSERT_NODE).map_err(db_error)?;
        write_node(&mut query, self.scope, node, &h)
    }

    fn merge(&self, left: Link, right: Link, depth: usize) -> io::Result<Link> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        match (left, right) {
            (None, r) => Ok(r),
            (l, None) => Ok(l),
            (Some(l), Some(r)) => {
                if (priority(&l), &l) < (priority(&r), &r) {
                    let mut n = self.load(&l)?;
                    n.right = self.merge(n.right.take(), Some(r), depth + 1)?;
                    self.save(&n)?;
                    Ok(Some(l))
                } else {
                    let mut n = self.load(&r)?;
                    n.left = self.merge(Some(l), n.left.take(), depth + 1)?;
                    self.save(&n)?;
                    Ok(Some(r))
                }
            }
        }
    }

    fn remove(&self, root: Link, path: &[u8], depth: usize) -> io::Result<Link> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        let Some(key) = root else {
            return Ok(None);
        };
        let mut n = self.load(&key)?;
        if path == key {
            let result = self.merge(n.left.take(), n.right.take(), depth + 1)?;
            self.db
                .execute(
                    "DELETE FROM content_merkle_nodes WHERE scope=?1 AND path=?2",
                    params![self.scope.0.as_slice(), key],
                )
                .map_err(db_error)?;
            return Ok(result);
        }
        if path < key.as_slice() {
            n.left = self.remove(n.left.take(), path, depth + 1)?;
        } else {
            n.right = self.remove(n.right.take(), path, depth + 1)?;
        }
        self.save(&n)?;
        Ok(Some(key))
    }

    // Split around a new key, which must not already exist.
    fn split(&self, root: Link, path: &[u8], depth: usize) -> io::Result<(Link, Link)> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        let Some(key) = root else {
            return Ok((None, None));
        };
        let mut n = self.load(&key)?;
        if key.as_slice() < path {
            let (left, right) = self.split(n.right.take(), path, depth + 1)?;
            n.right = left;
            self.save(&n)?;
            Ok((Some(key), right))
        } else {
            let (left, right) = self.split(n.left.take(), path, depth + 1)?;
            n.left = right;
            self.save(&n)?;
            Ok((left, Some(key)))
        }
    }

    fn insert(&self, root: Link, mut item: Node, depth: usize) -> io::Result<Link> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        let Some(key) = root else {
            self.save(&item)?;
            return Ok(Some(item.path));
        };
        if (priority(&item.path), &item.path) < (priority(&key), &key) {
            (item.left, item.right) = self.split(Some(key), &item.path, depth + 1)?;
            self.save(&item)?;
            Ok(Some(item.path))
        } else {
            let mut n = self.load(&key)?;
            if item.path < key {
                n.left = self.insert(n.left.take(), item, depth + 1)?;
            } else {
                n.right = self.insert(n.right.take(), item, depth + 1)?;
            }
            self.save(&n)?;
            Ok(Some(key))
        }
    }

    // Existing keys retain their priority and position. Only rehash their
    // ancestors; removing and reinserting would also rewrite the merge path.
    fn update(&self, root: &Link, path: &[u8], value: Digest, depth: usize) -> io::Result<bool> {
        if depth > 128 {
            return Err(invalid("content Merkle tree depth exceeded"));
        }
        let Some(key) = root else {
            return Ok(false);
        };
        let mut node = self.load(key)?;
        if path == key {
            if node.leaf != value {
                node.leaf = value;
                self.save(&node)?;
            }
            return Ok(true);
        }
        let found = if path < key.as_slice() {
            self.update(&node.left, path, value, depth + 1)?
        } else {
            self.update(&node.right, path, value, depth + 1)?
        };
        if found {
            self.save(&node)?;
        }
        Ok(found)
    }

    pub(super) fn set(
        &mut self,
        path: &[u8],
        value: Option<(&[u8], Option<&[u8]>)>,
    ) -> io::Result<()> {
        match value {
            None => {
                let root = self.root.take();
                self.root = self.remove(root, path, 0)?;
            }
            Some((stamp, digest)) => {
                let value = leaf(path, stamp, digest);
                if !self.update(&self.root, path, value, 0)? {
                    let root = self.root.take();
                    self.root = self.insert(
                        root,
                        Node {
                            path: path.to_vec(),
                            leaf: value,
                            left: None,
                            right: None,
                        },
                        0,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn commit_root(&self) -> io::Result<()> {
        let h = self.child_hash(&self.root)?;
        self.db
            .execute(
                "INSERT INTO content_merkle_roots(scope,root_path,hash) VALUES(?1,?2,?3)
             ON CONFLICT(scope) DO UPDATE SET root_path=excluded.root_path,hash=excluded.hash",
                params![self.scope.0.as_slice(), self.root, h.as_slice()],
            )
            .map_err(db_error)?;
        Ok(())
    }

    // Build the Cartesian tree from a sorted stream. Only the right spine is
    // retained in memory; each node is written once after its children.
    pub(super) fn rebuild(db: &'a Connection, scope: PlanScope) -> io::Result<Self> {
        db.execute(
            "DELETE FROM content_merkle_nodes WHERE scope=?1",
            params![scope.0.as_slice()],
        )
        .map_err(db_error)?;
        let mut tree = Self {
            db,
            scope,
            root: None,
        };
        let mut query = db
            .prepare("SELECT path,stamp,digest FROM content_members WHERE scope=?1 ORDER BY path")
            .map_err(db_error)?;
        let mut rows = query.query(params![scope.0.as_slice()]).map_err(db_error)?;
        let mut insert = db.prepare(UPSERT_NODE).map_err(db_error)?;
        let empty_hash = empty();
        let mut stack: Vec<SpineNode> = Vec::new();
        while let Some(row) = rows.next().map_err(db_error)? {
            let path: Vec<u8> = row.get(0).map_err(db_error)?;
            let stamp: Vec<u8> = row.get(1).map_err(db_error)?;
            let d: Option<Vec<u8>> = row.get(2).map_err(db_error)?;
            let priority = priority(&path);
            let mut left = None;
            while stack
                .last()
                .is_some_and(|n| (n.priority, &n.node.path) > (priority, &path))
            {
                let n = stack.pop().ok_or_else(|| invalid("invalid Merkle stack"))?;
                left = Some(finish_node(&mut insert, scope, n, left, empty_hash)?);
            }
            if stack.len() >= 128 {
                return Err(invalid("content Merkle tree depth exceeded"));
            }
            let (left, left_hash) = match left {
                Some((path, hash)) => (Some(path), hash),
                None => (None, empty_hash),
            };
            stack.push(SpineNode {
                node: Node {
                    leaf: leaf(&path, &stamp, d.as_deref()),
                    path,
                    left,
                    right: None,
                },
                priority,
                left_hash,
            });
        }
        let mut right = None;
        while let Some(n) = stack.pop() {
            right = Some(finish_node(&mut insert, scope, n, right, empty_hash)?);
        }
        tree.root = right.map(|(path, _)| path);
        tree.commit_root()?;
        Ok(tree)
    }
}
