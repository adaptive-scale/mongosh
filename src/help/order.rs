//! The order in which mongosh lists the methods of a class in its help.

use crate::classes::ShellClass;

/// The names for each class. mongosh lists fewer methods of cursors.
const ORDER: &[(ShellClass, &str)] = &[
    (
        ShellClass::Collection,
        "aggregate bulkWrite count countDocuments deleteMany deleteOne distinct estimatedDocumentCount \
         find findAndModify findOne renameCollection findOneAndDelete findOneAndReplace findOneAndUpdate \
         insert insertMany insertOne isCapped remove replaceOne update updateMany updateOne \
         compactStructuredEncryptionData convertToCapped createIndexes createIndex ensureIndex getIndexes \
         getIndexSpecs getIndices getIndexKeys dropIndexes dropIndex totalIndexSize reIndex getDB \
         getMongo dataSize storageSize totalSize drop exists getFullName getName runCommand explain stats \
         latencyStats initializeOrderedBulkOp initializeUnorderedBulkOp getPlanCache mapReduce validate \
         getShardVersion getShardDistribution getShardLocation watch hideIndex unhideIndex \
         analyzeShardKey configureQueryAnalyzer checkMetadataConsistency getSearchIndexes \
         createSearchIndex createSearchIndexes dropSearchIndex updateSearchIndex",
    ),
    (
        ShellClass::Explainable,
        "getCollection getVerbosity setVerbosity find aggregate count distinct findAndModify \
         findOneAndDelete findOneAndReplace findOneAndUpdate remove update mapReduce",
    ),
    (ShellClass::PlanCache, "clear clearPlansByQuery list listQueryShapes getPlansByQuery"),
    (
        ShellClass::Cursor,
        "addOption allowDiskUse allowPartialResults collation comment count hasNext hint limit max \
         maxAwaitTimeMS min next noCursorTimeout oplogReplay readPref returnKey size tailable maxScan \
         showRecordId readConcern",
    ),
    (ShellClass::AggregationCursor, ""),
    (ShellClass::RunCommandCursor, ""),
    (ShellClass::Bulk, "execute find insert toString getOperations"),
    (
        ShellClass::BulkFindOp,
        "collation arrayFilters hint delete deleteOne remove removeOne replaceOne updateOne update upsert",
    ),
    (
        ShellClass::Database,
        "getMongo getName getCollectionNames getCollectionInfos runCommand adminCommand aggregate \
         getSiblingDB getCollection dropDatabase createUser updateUser changeUserPassword logout dropUser \
         dropAllUsers auth grantRolesToUser revokeRolesFromUser getUser getUsers createCollection \
         createEncryptedCollection createView createRole updateRole dropRole dropAllRoles \
         grantRolesToRole revokeRolesFromRole grantPrivilegesToRole revokePrivilegesFromRole getRole \
         getRoles currentOp killOp shutdownServer fsyncLock fsyncUnlock version serverBits isMaster hello \
         serverBuildInfo serverStatus stats hostInfo serverCmdLineOpts rotateCertificates \
         printCollectionStats getProfilingStatus setProfilingLevel setLogLevel getLogComponents \
         commandHelp listCommands getLastErrorObj getLastError printShardingStatus \
         printSecondaryReplicationInfo getReplicationInfo printReplicationInfo printSlaveReplicationInfo \
         setSecondaryOk watch sql checkMetadataConsistency",
    ),
    (
        ShellClass::Mongo,
        "getDB getCollection getURI getDBs bulkWrite getDBNames close getReadPrefMode getReadPrefTagSet \
         getReadPref getReadConcern getWriteConcern setReadPref setReadConcern setWriteConcern \
         startSession setCausalConsistency isCausalConsistency setSecondaryOk watch getClientEncryption \
         getKeyVault convertShardKeyToHashed",
    ),
    (
        ShellClass::ReplicaSet,
        "initiate config conf reconfig reconfigForPSASet status isMaster hello \
         printSecondaryReplicationInfo printSlaveReplicationInfo printReplicationInfo add addArb remove \
         freeze stepDown syncFrom secondaryOk",
    ),
    (
        ShellClass::Shard,
        "enableSharding commitReshardCollection abortReshardCollection shardCollection reshardCollection \
         status addShard addShardToZone addShardTag updateZoneKeyRange addTagRange removeRangeFromZone \
         removeTagRange removeShardFromZone removeShardTag enableAutoSplit disableAutoSplit splitAt \
         splitFind moveChunk moveRange balancerCollectionStatus enableBalancing disableBalancing \
         enableMigrations disableMigrations getBalancerState isBalancerRunning startBalancer stopBalancer \
         setBalancerState getShardedDataDistribution startAutoMerger stopAutoMerger isAutoMergerEnabled \
         disableAutoMerger enableAutoMerger checkMetadataConsistency shardAndDistributeCollection \
         moveCollection abortMoveCollection unshardCollection abortUnshardCollection listShards \
         isConfigShardEnabled shardDrainingStatus getTransitionToDedicatedConfigServerStatus",
    ),
];

/// Put methods in the order of mongosh, with those that it does not list after them.
/// A class that is not in the table keeps its own order.
pub(super) fn sort(class: ShellClass, methods: &mut [(&'static str, &'static str)]) {
    let Some((_, order)) = ORDER.iter().find(|(ordered, _)| *ordered == class) else { return };
    let position = |name: &str| order.split_whitespace().position(|ordered| ordered == name).unwrap_or(usize::MAX);
    methods.sort_by_key(|(name, _)| (position(name), *name));
}

#[cfg(test)]
mod tests {
    use rquickjs::Value;

    use super::*;
    use crate::engine::Engine;

    #[test]
    fn every_ordered_method_exists() {
        Engine::new().unwrap().context().with(|ctx| {
            for (class, names) in ORDER {
                let prototype = class.prototype(&ctx).unwrap();
                for name in names.split_whitespace() {
                    assert!(prototype.get::<_, Value>(name).unwrap().is_function(), "{}.{name}", class.name());
                }
            }
        });
    }
}
