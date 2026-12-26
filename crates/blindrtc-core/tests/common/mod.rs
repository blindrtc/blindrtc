//! A few people with their own providers, and a pretend server that hands
//! messages around. Shared by the integration tests.

#![allow(dead_code)]

pub mod sim;

use blindrtc_core::CIPHERSUITE;
use blindrtc_core::wire::{RoomExtension, encode};
use openmls::prelude::{tls_codec::*, *};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;

pub struct Person {
    pub name: String,
    pub provider: OpenMlsRustCrypto,
    pub signer: SignatureKeyPair,
    pub credential: CredentialWithKey,
}

impl Person {
    pub fn new(name: &str) -> Self {
        let signer = SignatureKeyPair::new(CIPHERSUITE.signature_algorithm()).unwrap();
        Self::with_signer(name, signer)
    }

    /// The same person on a fresh page: a new provider, so no group state, but
    /// the signature key it kept in tab storage.
    pub fn reloaded(self) -> Self {
        Self::with_signer(&self.name, self.signer)
    }

    pub fn with_signer(name: &str, signer: SignatureKeyPair) -> Self {
        let provider = OpenMlsRustCrypto::default();
        signer.store(provider.storage()).unwrap();
        let credential = CredentialWithKey {
            credential: BasicCredential::new(name.as_bytes().to_vec()).into(),
            signature_key: signer.to_public_vec().into(),
        };
        Self {
            name: name.to_owned(),
            provider,
            signer,
            credential,
        }
    }

    pub fn key_package(&self) -> KeyPackage {
        self.key_package_bundle().key_package().clone()
    }

    pub fn key_package_bundle(&self) -> KeyPackageBundle {
        KeyPackage::builder()
            .leaf_node_capabilities(room_capabilities())
            .build(
                CIPHERSUITE,
                &self.provider,
                &self.signer,
                self.credential.clone(),
            )
            .unwrap()
    }

    pub fn create_group(&self) -> MlsGroup {
        MlsGroup::new(
            &self.provider,
            &self.signer,
            &create_config(),
            self.credential.clone(),
        )
        .unwrap()
    }

    /// A group with this room extension.
    pub fn create_room(&self, room: &RoomExtension) -> MlsGroup {
        let extensions = Extensions::from_vec(vec![
            Extension::Unknown(0xFB01, UnknownExtension(encode(room))),
            Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
                &[ExtensionType::Unknown(0xFB01)],
                &[],
                &[],
            )),
        ])
        .unwrap();
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(CIPHERSUITE)
            .capabilities(room_capabilities())
            .with_group_context_extensions(extensions)
            .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
            .use_ratchet_tree_extension(true)
            .max_past_epochs(1)
            .build();
        let credential = self.credential.clone();
        MlsGroup::new(&self.provider, &self.signer, &config, credential).unwrap()
    }

    pub fn join(&self, welcome: &[u8]) -> MlsGroup {
        let welcome = match MlsMessageIn::tls_deserialize_exact(welcome)
            .unwrap()
            .extract()
        {
            MlsMessageBodyIn::Welcome(welcome) => welcome,
            other => panic!("expected a Welcome, got {other:?}"),
        };
        StagedWelcome::new_from_welcome(&self.provider, &join_config(), welcome, None)
            .unwrap()
            .into_group(&self.provider)
            .unwrap()
    }
}

/// SPEC.md §4.2: every group message a PrivateMessage, the ratchet tree in the
/// Welcome, one past epoch kept.
pub fn create_config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder()
        .ciphersuite(CIPHERSUITE)
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(1)
        .build()
}

pub fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(PURE_CIPHERTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(true)
        .max_past_epochs(1)
        .build()
}

/// A commit and its Welcome, as bytes on the wire.
pub struct Committed {
    pub commit: Vec<u8>,
    pub welcome: Option<Vec<u8>>,
    pub welcome_message: Option<MlsMessageOut>,
}

/// Commits removals and adds in one commit, without merging it: as SPEC.md
/// §4.6 says, a committer merges only once its commit comes back in order.
pub fn commit(
    person: &Person,
    group: &mut MlsGroup,
    removals: Vec<LeafNodeIndex>,
    adds: Vec<KeyPackage>,
) -> Result<Committed, String> {
    let bundle = group
        .commit_builder()
        .propose_removals(removals)
        .propose_adds(adds)
        .load_psks(person.provider.storage())
        .map_err(|error| format!("{error:?}"))?
        .build(
            person.provider.rand(),
            person.provider.crypto(),
            &person.signer,
            |_| true,
        )
        .map_err(|error| format!("{error:?}"))?
        .stage_commit(&person.provider)
        .map_err(|error| format!("{error:?}"))?;
    let (commit, welcome, _) = bundle.into_messages();
    Ok(Committed {
        commit: commit.tls_serialize_detached().unwrap(),
        welcome: welcome
            .as_ref()
            .map(|welcome| welcome.tls_serialize_detached().unwrap()),
        welcome_message: welcome,
    })
}

/// The group as it is now, signed by `person`, for someone outside it.
pub fn group_info(person: &Person, group: &MlsGroup) -> Vec<u8> {
    group
        .export_group_info(person.provider.crypto(), &person.signer, true)
        .unwrap()
        .tls_serialize_detached()
        .unwrap()
}

/// An external commit ([RFC 9420] §12.4.3.2) made from a GroupInfo. The group
/// it returns is already in the new epoch.
pub fn external_commit(person: &Person, group_info: &[u8]) -> (MlsGroup, Vec<u8>) {
    let group_info = match MlsMessageIn::tls_deserialize_exact(group_info)
        .unwrap()
        .extract()
    {
        MlsMessageBodyIn::GroupInfo(group_info) => group_info,
        other => panic!("expected a GroupInfo, got {other:?}"),
    };
    let (group, bundle) = MlsGroup::external_commit_builder()
        .with_config(join_config())
        .build_group(&person.provider, group_info, person.credential.clone())
        .unwrap()
        .leaf_node_parameters(
            LeafNodeParameters::builder()
                .with_capabilities(room_capabilities())
                .build(),
        )
        .load_psks(person.provider.storage())
        .unwrap()
        .build(
            person.provider.rand(),
            person.provider.crypto(),
            &person.signer,
            |_| true,
        )
        .unwrap()
        .finalize(&person.provider)
        .unwrap();
    let commit = bundle.into_commit().tls_serialize_detached().unwrap();
    (group, commit)
}

/// What a member got out of a message.
pub enum Got {
    Commit,
    Application(Vec<u8>),
}

/// Processes one message from the server. Commits are merged at once.
pub fn receive(person: &Person, group: &mut MlsGroup, message: &[u8]) -> Result<Got, String> {
    let message = MlsMessageIn::tls_deserialize_exact(message)
        .map_err(|error| format!("{error:?}"))?
        .try_into_protocol_message()
        .map_err(|error| format!("{error:?}"))?;
    let processed = group
        .process_message(&person.provider, message)
        .map_err(|error| format!("{error:?}"))?;
    match processed.into_content() {
        ProcessedMessageContent::ApplicationMessage(message) => {
            Ok(Got::Application(message.into_bytes()))
        }
        ProcessedMessageContent::StagedCommitMessage(staged) => {
            group
                .merge_staged_commit(&person.provider, *staged)
                .map_err(|error| format!("{error:?}"))?;
            Ok(Got::Commit)
        }
        _ => Err("unexpected message".to_owned()),
    }
}

/// Receives an application message and checks its text.
pub fn expect_text(person: &Person, group: &mut MlsGroup, message: &[u8], text: &[u8]) {
    match receive(person, group, message) {
        Ok(Got::Application(got)) => assert_eq!(got, text, "{} read the wrong text", person.name),
        Ok(Got::Commit) => panic!("{} got a commit, not a message", person.name),
        Err(error) => panic!("{} could not read the message: {error}", person.name),
    }
}

pub fn send(person: &Person, group: &mut MlsGroup, text: &[u8]) -> Vec<u8> {
    group
        .create_message(&person.provider, &person.signer, text)
        .unwrap()
        .tls_serialize_detached()
        .unwrap()
}

/// Alice creates a group and admits everyone else, one commit each, as admins
/// do. Returns the groups in the same order as the people.
pub fn room(people: &[&Person]) -> Vec<MlsGroup> {
    let (alice, others) = people.split_first().unwrap();
    let mut groups = vec![alice.create_group()];
    for (index, person) in others.iter().enumerate() {
        let committed = commit(alice, &mut groups[0], vec![], vec![person.key_package()]).unwrap();
        groups[0].merge_pending_commit(&alice.provider).unwrap();
        for (member, group) in others[..index].iter().zip(groups[1..].iter_mut()) {
            receive(member, group, &committed.commit).unwrap();
        }
        groups.push(person.join(&committed.welcome.unwrap()));
    }
    groups
}

pub fn leaf_of(group: &MlsGroup, person: &Person) -> LeafNodeIndex {
    group
        .members()
        .find(|member| member.signature_key == person.signer.public())
        .map(|member| member.index)
        .expect("the person is a member")
}

/// What a room client's leaf supports (SPEC.md §4.2), so these people can be
/// added to a room's group.
pub fn room_capabilities() -> Capabilities {
    Capabilities::new(
        None,
        Some(&[CIPHERSUITE]),
        Some(&[ExtensionType::Unknown(0xFB01)]),
        None,
        Some(&[CredentialType::Basic]),
    )
}
